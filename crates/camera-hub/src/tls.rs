//! Built-in rustls TLS listener, PEM loading and peer-address injection.

use std::convert::Infallible;
use std::io;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use axum::Router;
use axum::extract::ConnectInfo;
use axum::serve::{IncomingStream, Listener};
use rustls::ServerConfig;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_rustls::TlsAcceptor;
use tokio_rustls::server::TlsStream;
use tower::Service;

/// Environment variable naming the PEM certificate chain path.
pub const TLS_CERT_ENV: &str = "CAMERA_HUB_TLS_CERT";
/// Environment variable naming the PEM private key path.
pub const TLS_KEY_ENV: &str = "CAMERA_HUB_TLS_KEY";
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// TLS certificate/key paths configured via environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TlsSettings {
    /// PEM certificate chain (leaf first).
    pub cert_path: PathBuf,
    /// PEM private key (PKCS#8, PKCS#1 or SEC1).
    pub key_path: PathBuf,
}

/// Reads `CAMERA_HUB_TLS_CERT` and `CAMERA_HUB_TLS_KEY` from `lookup`.
///
/// Both unset (or empty) means plain HTTP. Setting only one is a startup error.
pub fn tls_settings_from_env(
    lookup: impl Fn(&str) -> Option<String>,
) -> Result<Option<TlsSettings>, String> {
    let cert = lookup(TLS_CERT_ENV).filter(|value| !value.trim().is_empty());
    let key = lookup(TLS_KEY_ENV).filter(|value| !value.trim().is_empty());
    match (cert, key) {
        (None, None) => Ok(None),
        (Some(cert), Some(key)) => Ok(Some(TlsSettings {
            cert_path: PathBuf::from(cert.trim()),
            key_path: PathBuf::from(key.trim()),
        })),
        (Some(_), None) => Err(format!(
            "{TLS_CERT_ENV} is set but {TLS_KEY_ENV} is missing; set both or neither"
        )),
        (None, Some(_)) => Err(format!(
            "{TLS_KEY_ENV} is set but {TLS_CERT_ENV} is missing; set both or neither"
        )),
    }
}

/// Installs the ring CryptoProvider once and builds a TLS 1.2/1.3 acceptor
/// with ALPN `http/1.1`.
#[allow(
    deprecated,
    reason = "rustls 0.23.49 exposes the ring provider/default builder only via deprecated APIs; ring has no post-quantum support"
)]
pub fn load_tls_acceptor(settings: &TlsSettings) -> Result<TlsAcceptor, String> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let certs = load_cert_chain(&settings.cert_path)?;
    let key = PrivateKeyDer::from_pem_file(&settings.key_path).map_err(|error| {
        format!(
            "failed to read TLS private key '{}': {error}",
            settings.key_path.display()
        )
    })?;
    let mut config = ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|error| format!("invalid TLS certificate/key: {error}"))?;
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(TlsAcceptor::from(Arc::new(config)))
}

fn load_cert_chain(path: &Path) -> Result<Vec<CertificateDer<'static>>, String> {
    let reader = CertificateDer::pem_file_iter(path).map_err(|error| {
        format!(
            "failed to read TLS certificate '{}': {error}",
            path.display()
        )
    })?;
    let certs = reader
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| format!("invalid TLS certificate PEM '{}': {error}", path.display()))?;
    if certs.is_empty() {
        return Err(format!(
            "TLS certificate file '{}' contains no certificates",
            path.display()
        ));
    }
    Ok(certs)
}

/// TCP listener that accepts concurrent TLS handshakes (10 s timeout) and
/// yields handshaked streams with their peer address.
pub struct TlsListener {
    addr: SocketAddr,
    ready: mpsc::Receiver<(TlsStream<TcpStream>, SocketAddr)>,
}

impl TlsListener {
    /// Takes ownership of a bound TCP listener and starts the TLS accept loop.
    pub fn bind(tcp: TcpListener, acceptor: TlsAcceptor) -> io::Result<Self> {
        let addr = tcp.local_addr()?;
        let (tx, rx) = mpsc::channel(64);
        tokio::spawn(accept_loop(tcp, acceptor, tx));
        Ok(Self { addr, ready: rx })
    }
}

async fn accept_loop(
    tcp: TcpListener,
    acceptor: TlsAcceptor,
    tx: mpsc::Sender<(TlsStream<TcpStream>, SocketAddr)>,
) {
    loop {
        let (stream, peer) = match tcp.accept().await {
            Ok(pair) => pair,
            Err(error) => {
                if !is_connection_error(&error) {
                    tracing::warn!(error = %error, "tls listener accept failed");
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
                continue;
            }
        };
        let acceptor = acceptor.clone();
        let tx = tx.clone();
        tokio::spawn(async move {
            match tokio::time::timeout(HANDSHAKE_TIMEOUT, acceptor.accept(stream)).await {
                Ok(Ok(tls_stream)) => {
                    let _ = tx.send((tls_stream, peer)).await;
                }
                Ok(Err(error)) => tracing::debug!(error = %error, "tls handshake failed"),
                Err(_) => tracing::debug!("tls handshake timed out"),
            }
        });
    }
}

fn is_connection_error(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::ConnectionRefused
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::ConnectionReset
    )
}

impl Listener for TlsListener {
    type Io = TlsStream<TcpStream>;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        match self.ready.recv().await {
            Some(item) => item,
            None => std::future::pending().await,
        }
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        Ok(self.addr)
    }
}

/// Per-connection make service that injects `ConnectInfo(peer_addr)` so the
/// existing handlers work identically for plain TCP and TLS connections.
#[derive(Clone)]
pub struct ConnectInfoMakeService {
    router: Router,
}

/// Wraps the router for use with [`axum::serve`] and a [`TlsListener`].
pub fn make_service(router: Router) -> ConnectInfoMakeService {
    ConnectInfoMakeService { router }
}

impl<'a> Service<IncomingStream<'a, TlsListener>> for ConnectInfoMakeService {
    type Response = Router;
    type Error = Infallible;
    type Future = std::future::Ready<Result<Router, Infallible>>;

    fn poll_ready(&mut self, _cx: &mut Context<'_>) -> Poll<Result<(), Infallible>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, stream: IncomingStream<'a, TlsListener>) -> Self::Future {
        let peer = *stream.remote_addr();
        let router = self
            .router
            .clone()
            .layer(axum::Extension(ConnectInfo(peer)));
        std::future::ready(Ok(router))
    }
}

#[cfg(test)]
#[allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "test code asserts with expect/unwrap"
)]
mod tests {
    use super::*;
    use std::fs;
    use std::process::Command;

    fn lookup_from(vars: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: std::collections::HashMap<String, String> = vars
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect();
        move |name| map.get(name).cloned()
    }

    #[test]
    fn env_parsing_requires_both_cert_and_key() {
        let none = tls_settings_from_env(lookup_from(&[])).expect("none");
        assert!(none.is_none());
        let empty = tls_settings_from_env(lookup_from(&[(TLS_CERT_ENV, " "), (TLS_KEY_ENV, "")]))
            .expect("empty treated as unset");
        assert!(empty.is_none());
        let both = tls_settings_from_env(lookup_from(&[
            (TLS_CERT_ENV, "/tmp/cert.pem"),
            (TLS_KEY_ENV, "/tmp/key.pem"),
        ]))
        .expect("both")
        .expect("settings");
        assert_eq!(both.cert_path, PathBuf::from("/tmp/cert.pem"));
        assert_eq!(both.key_path, PathBuf::from("/tmp/key.pem"));
        let only_cert =
            tls_settings_from_env(lookup_from(&[(TLS_CERT_ENV, "/tmp/cert.pem")])).unwrap_err();
        assert!(only_cert.contains(TLS_KEY_ENV), "{only_cert}");
        let only_key =
            tls_settings_from_env(lookup_from(&[(TLS_KEY_ENV, "/tmp/key.pem")])).unwrap_err();
        assert!(only_key.contains(TLS_CERT_ENV), "{only_key}");
    }

    #[test]
    fn load_acceptor_rejects_missing_and_invalid_pem() {
        let dir = tempfile::tempdir().unwrap();
        let missing = TlsSettings {
            cert_path: dir.path().join("missing-cert.pem"),
            key_path: dir.path().join("missing-key.pem"),
        };
        let error = load_tls_acceptor(&missing).map(|_| ()).unwrap_err();
        assert!(error.contains("certificate"), "{error}");

        let bad_cert = dir.path().join("bad-cert.pem");
        let bad_key = dir.path().join("bad-key.pem");
        fs::write(&bad_cert, "not a certificate").unwrap();
        fs::write(&bad_key, "not a key").unwrap();
        let settings = TlsSettings {
            cert_path: bad_cert,
            key_path: bad_key.clone(),
        };
        let error = load_tls_acceptor(&settings).map(|_| ()).unwrap_err();
        assert!(error.to_lowercase().contains("certificate"), "{error}");

        let valid_dir = dir.path();
        let (cert, key) = match generate_self_signed(valid_dir) {
            Some(paths) => paths,
            None => return,
        };
        let invalid_key = TlsSettings {
            cert_path: cert,
            key_path: bad_key,
        };
        assert!(load_tls_acceptor(&invalid_key).is_err());
        let invalid_cert = TlsSettings {
            cert_path: dir.path().join("bad-cert.pem"),
            key_path: key,
        };
        assert!(load_tls_acceptor(&invalid_cert).is_err());
    }

    fn generate_self_signed(dir: &std::path::Path) -> Option<(PathBuf, PathBuf)> {
        let cert = dir.join("cert.pem");
        let key = dir.join("key.pem");
        let status = Command::new("openssl")
            .args([
                "req",
                "-x509",
                "-newkey",
                "ec",
                "-pkeyopt",
                "ec_paramgen_curve:prime256v1",
                "-nodes",
                "-keyout",
                key.to_str()?,
                "-out",
                cert.to_str()?,
                "-days",
                "1",
                "-subj",
                "/CN=localhost",
            ])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .ok()?;
        status.success().then_some((cert, key))
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn tls_listener_injects_connect_info_and_bad_handshake_recovers() {
        let dir = tempfile::tempdir().unwrap();
        let Some((cert, key)) = generate_self_signed(dir.path()) else {
            return;
        };
        if Command::new("curl")
            .arg("--version")
            .stdout(std::process::Stdio::null())
            .status()
            .map(|status| !status.success())
            .unwrap_or(true)
        {
            return;
        }
        let acceptor = load_tls_acceptor(&TlsSettings {
            cert_path: cert,
            key_path: key,
        })
        .expect("acceptor");
        let tcp = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = tcp.local_addr().unwrap();
        let listener = TlsListener::bind(tcp, acceptor).unwrap();
        let router = Router::new().route(
            "/peer",
            axum::routing::get(|ConnectInfo(peer): ConnectInfo<SocketAddr>| async move {
                peer.ip().to_string()
            }),
        );
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, make_service(router)).await;
        });
        // A plain HTTP request on the TLS port must fail without killing the listener.
        let _ = Command::new("curl")
            .args(["-sS", "-m", "2", &format!("http://{addr}/peer")])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        let output = Command::new("curl")
            .args(["-sk", "-m", "5", &format!("https://{addr}/peer")])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(String::from_utf8_lossy(&output.stdout), "127.0.0.1");
        server.abort();
    }
}
