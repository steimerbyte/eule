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
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, mpsc};
use tokio_rustls::TlsAcceptor;
use tokio_rustls::server::TlsStream;
use tower::Service;

/// Environment variable naming the PEM certificate chain path.
pub const TLS_CERT_ENV: &str = "CAMERA_HUB_TLS_CERT";
/// Environment variable naming the PEM private key path.
pub const TLS_KEY_ENV: &str = "CAMERA_HUB_TLS_KEY";
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const TLS_HANDSHAKE_RECORD: u8 = 0x16;
const PROTOCOL_SNIFF_TIMEOUT: Duration = Duration::from_secs(5);
const HTTP_HEAD_TIMEOUT: Duration = Duration::from_secs(2);
const HTTP_RESPONSE_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_HTTP_HEAD_BYTES: usize = 8 * 1024;
const MAX_HTTP_TARGET_BYTES: usize = 2 * 1024;
const MAX_PLAINTEXT_HANDLERS: usize = 16;
const BAD_REQUEST_RESPONSE: &[u8] = b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\nCache-Control: no-store\r\n\r\n";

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
/// yields handshaked streams with their peer address. Plaintext HTTP on the
/// same port receives a bounded 308 redirect to HTTPS; non-TLS garbage is closed.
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
    let plaintext_slots = Arc::new(Semaphore::new(MAX_PLAINTEXT_HANDLERS));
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
        let plaintext_slots = Arc::clone(&plaintext_slots);
        tokio::spawn(async move {
            let mut first_byte = [0u8; 1];
            let first_byte =
                match tokio::time::timeout(PROTOCOL_SNIFF_TIMEOUT, stream.peek(&mut first_byte))
                    .await
                {
                    Ok(Ok(1)) => first_byte[0],
                    _ => return,
                };
            if first_byte == TLS_HANDSHAKE_RECORD {
                match tokio::time::timeout(HANDSHAKE_TIMEOUT, acceptor.accept(stream)).await {
                    Ok(Ok(tls_stream)) => {
                        let _ = tx.send((tls_stream, peer)).await;
                    }
                    Ok(Err(error)) => tracing::debug!(error = %error, "tls handshake failed"),
                    Err(_) => tracing::debug!("tls handshake timed out"),
                }
                return;
            }
            if !is_http_method_start(first_byte) {
                return;
            }
            let Ok(_permit) = plaintext_slots.try_acquire_owned() else {
                return;
            };
            handle_plain_http_request(stream).await;
        });
    }
}

fn is_http_method_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic()
}

fn is_http_method_token(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
        || matches!(
            byte,
            b'!' | b'#'
                | b'$'
                | b'%'
                | b'&'
                | b'\''
                | b'*'
                | b'+'
                | b'-'
                | b'.'
                | b'^'
                | b'_'
                | b'`'
                | b'|'
                | b'~'
        )
}

async fn read_plain_http_head(stream: &mut TcpStream) -> io::Result<Option<Vec<u8>>> {
    let mut head = Vec::with_capacity(512);
    let mut chunk = [0u8; 1024];
    loop {
        let remaining = MAX_HTTP_HEAD_BYTES - head.len();
        if remaining == 0 {
            return Ok(None);
        }
        let limit = remaining.min(chunk.len());
        let read_count = stream.read(&mut chunk[..limit]).await?;
        if read_count == 0 {
            return Ok(None);
        }
        head.extend_from_slice(&chunk[..read_count]);
        if head.windows(4).any(|window| window == b"\r\n\r\n") {
            return Ok(Some(head));
        }
    }
}

fn parse_redirect_target(request_head: &[u8]) -> Option<&str> {
    let line_end = request_head
        .windows(2)
        .position(|window| window == b"\r\n")?;
    let request_line = &request_head[..line_end];
    let mut parts = request_line.split(|&byte| byte == b' ');
    let method = parts.next()?;
    let target = parts.next()?;
    let version = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    if method.is_empty() || !method.iter().all(|&byte| is_http_method_token(byte)) {
        return None;
    }
    if version != b"HTTP/1.0" && version != b"HTTP/1.1" {
        return None;
    }
    if !target.starts_with(b"/") || target.len() > MAX_HTTP_TARGET_BYTES {
        return None;
    }
    if !target.iter().all(|&byte| (0x21..=0x7e).contains(&byte)) {
        return None;
    }
    let target = std::str::from_utf8(target).ok()?;
    Some(target)
}

fn format_https_location(local_addr: SocketAddr, target: &str) -> String {
    format!("https://{local_addr}{target}")
}

async fn write_plain_http_response(stream: &mut TcpStream, response: &[u8]) {
    let write = async {
        stream.write_all(response).await?;
        stream.shutdown().await
    };
    let _ = tokio::time::timeout(HTTP_RESPONSE_TIMEOUT, write).await;
}

async fn handle_plain_http_request(mut stream: TcpStream) {
    let Ok(local_addr) = stream.local_addr() else {
        return;
    };
    let head_result =
        tokio::time::timeout(HTTP_HEAD_TIMEOUT, read_plain_http_head(&mut stream)).await;
    let head = match head_result {
        Ok(Ok(Some(head))) => head,
        Ok(Ok(None)) | Err(_) => {
            write_plain_http_response(&mut stream, BAD_REQUEST_RESPONSE).await;
            return;
        }
        Ok(Err(_)) => return,
    };
    let Some(target) = parse_redirect_target(&head) else {
        write_plain_http_response(&mut stream, BAD_REQUEST_RESPONSE).await;
        return;
    };
    let location = format_https_location(local_addr, target);
    let response = format!(
        "HTTP/1.1 308 Permanent Redirect\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\nCache-Control: no-store\r\n\r\n"
    );
    write_plain_http_response(&mut stream, response.as_bytes()).await;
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

    #[test]
    fn plain_http_target_parser_preserves_origin_target_and_rejects_bad_input() {
        let get = b"GET /live/1?x=1&next=%2F HTTP/1.1\r\nHost: evil.example\r\n\r\n";
        assert_eq!(parse_redirect_target(get), Some("/live/1?x=1&next=%2F"));
        let post = b"POST /api/v1/items?q=a+b HTTP/1.0\r\n\r\n";
        assert_eq!(parse_redirect_target(post), Some("/api/v1/items?q=a+b"));
        assert_eq!(parse_redirect_target(b"HEAD / HTTP/1.1\r\n\r\n"), Some("/"));
        let max_target = format!("/{}", "a".repeat(MAX_HTTP_TARGET_BYTES - 1));
        let max_head = format!("GET {max_target} HTTP/1.1\r\n\r\n");
        assert_eq!(
            parse_redirect_target(max_head.as_bytes()),
            Some(max_target.as_str())
        );

        let oversized_target = format!("/{}", "a".repeat(MAX_HTTP_TARGET_BYTES));
        let oversized_head = format!("GET {oversized_target} HTTP/1.1\r\n\r\n");
        let invalid: &[&[u8]] = &[
            b"GET http://evil.example/ HTTP/1.1\r\n\r\n",
            b"GET * HTTP/1.1\r\n\r\n",
            b"GET / HTTP/2.0\r\n\r\n",
            b"GET / HTTP/1\r\n\r\n",
            b"GET / HTTP/1.1 extra\r\n\r\n",
            b"GET  / HTTP/1.1\r\n\r\n",
            b"GET /a b HTTP/1.1\r\n\r\n",
            b"GET /a\tb HTTP/1.1\r\n\r\n",
            b"GET /a\rb HTTP/1.1\r\n\r\n",
            b"GET /a\nb HTTP/1.1\r\n\r\n",
            b"GET /a\x00b HTTP/1.1\r\n\r\n",
            b"GET /a\x1fb HTTP/1.1\r\n\r\n",
            b"GET /a\x7fb HTTP/1.1\r\n\r\n",
            b"GET /a\xc3\xa4 HTTP/1.1\r\n\r\n",
            b"G@T / HTTP/1.1\r\n\r\n",
            b"GET /a\r\nInjected: 1 HTTP/1.1\r\n\r\n",
            b"GET /\r\n\r\n",
            b"GET / HTTP/1.1",
        ];
        for bad in invalid {
            assert!(parse_redirect_target(bad).is_none(), "{bad:?}");
        }
        assert!(parse_redirect_target(oversized_head.as_bytes()).is_none());
    }

    #[test]
    fn https_redirect_location_formats_ipv4_and_ipv6_local_addresses() {
        let ipv4: SocketAddr = "192.0.2.10:8080".parse().unwrap();
        assert_eq!(
            format_https_location(ipv4, "/live/1?x=1"),
            "https://192.0.2.10:8080/live/1?x=1"
        );
        let ipv6: SocketAddr = "[2001:db8::1]:8080".parse().unwrap();
        assert_eq!(
            format_https_location(ipv6, "/?q=1"),
            "https://[2001:db8::1]:8080/?q=1"
        );
        let ipv6_alt: SocketAddr = "[::1]:8443".parse().unwrap();
        assert_eq!(format_https_location(ipv6_alt, "/"), "https://[::1]:8443/");
    }

    async fn send_raw_tcp_request(addr: SocketAddr, request: &[u8]) -> Vec<u8> {
        let mut stream = TcpStream::connect(addr).await.unwrap();
        let _ = stream.write_all(request).await;
        let mut response = Vec::new();
        let _ =
            tokio::time::timeout(Duration::from_secs(4), stream.read_to_end(&mut response)).await;
        response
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
    async fn tls_listener_redirects_plain_http_and_keeps_https_connect_info() {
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

        let response = send_raw_tcp_request(
            addr,
            b"GET /live/1?x=1 HTTP/1.1\r\nHost: evil.example\r\n\r\n",
        )
        .await;
        let text = String::from_utf8(response).expect("redirect must be text, not binary");
        assert!(
            text.starts_with("HTTP/1.1 308 Permanent Redirect\r\n"),
            "{text:?}"
        );
        assert!(
            text.contains(&format!("Location: https://{addr}/live/1?x=1\r\n")),
            "{text:?}"
        );
        assert!(
            text.contains("\r\nContent-Length: 0\r\nConnection: close\r\n"),
            "{text:?}"
        );
        assert!(
            text.contains("\r\nCache-Control: no-store\r\n\r\n"),
            "{text:?}"
        );
        assert!(!text.contains("evil.example"), "{text:?}");
        assert!(!text.to_lowercase().contains("set-cookie"), "{text:?}");

        let post = send_raw_tcp_request(
            addr,
            b"POST /live/1?x=1 HTTP/1.1\r\nHost: evil.example\r\nContent-Length: 0\r\n\r\n",
        )
        .await;
        let post_text = String::from_utf8(post).expect("POST redirect must be text");
        assert!(
            post_text.starts_with("HTTP/1.1 308 Permanent Redirect\r\n"),
            "{post_text:?}"
        );
        assert!(
            post_text.contains(&format!("Location: https://{addr}/live/1?x=1\r\n")),
            "{post_text:?}"
        );

        let malformed_requests: &[&[u8]] = &[
            b"GET http://evil.example/ HTTP/1.1\r\nHost: evil.example\r\n\r\n",
            b"GET /bad\x01 HTTP/1.1\r\nHost: evil.example\r\n\r\n",
            b"GET /bad path HTTP/1.1\r\nHost: evil.example\r\n\r\n",
        ];
        for malformed in malformed_requests {
            let response = send_raw_tcp_request(addr, malformed).await;
            let text = String::from_utf8(response).expect("400 response must be text");
            assert!(text.starts_with("HTTP/1.1 400 Bad Request\r\n"), "{text:?}");
            assert!(text.contains("\r\nConnection: close\r\n"), "{text:?}");
            assert!(!text.contains("Location:"), "{text:?}");
        }

        let mut oversized = b"GET /".to_vec();
        oversized.resize(MAX_HTTP_HEAD_BYTES, b'a');
        let response = send_raw_tcp_request(addr, &oversized).await;
        let text = String::from_utf8(response).expect("oversized response must be text");
        assert!(text.starts_with("HTTP/1.1 400 Bad Request\r\n"), "{text:?}");

        let garbage = send_raw_tcp_request(addr, &[0x00, 0x01, 0x02, 0x03]).await;
        assert!(garbage.is_empty(), "{garbage:?}");

        // An invalid TLS ClientHello record exercises the handshake error path;
        // the listener must still serve later HTTPS connections.
        let mut bad_tls = TcpStream::connect(addr).await.unwrap();
        let _ = bad_tls
            .write_all(&[0x16, 0x03, 0x03, 0x00, 0x05, 1, 2, 3, 4, 5])
            .await;
        let _ = tokio::time::timeout(Duration::from_secs(1), bad_tls.read(&mut [0u8; 1])).await;

        let output = Command::new("curl")
            .args(["-sk", "-m", "5", &format!("https://{addr}/peer")])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(String::from_utf8_lossy(&output.stdout), "127.0.0.1");
        server.abort();
    }
}
