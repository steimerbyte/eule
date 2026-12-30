//! Binary entry point for the camera-hub server.

#![forbid(unsafe_code)]

mod logging;

use std::io::{self, Write};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;

use hub_api::{AppState, HubConfig};
use tokio::net::TcpListener;
use tokio::sync::watch;

const DEFAULT_BIND: &str = "0.0.0.0:8080";
const DEFAULT_FFMPEG_BIN: &str = "/usr/bin/ffmpeg";

fn main() -> ExitCode {
    let arg = std::env::args().nth(1);
    match arg.as_deref() {
        None | Some("serve") => run_serve(),
        Some("reset-setup-token") => run_reset_setup_token(),
        Some("version") | Some("--version") | Some("-V") => run_version(),
        Some("help") | Some("--help") | Some("-h") => {
            print_usage();
            ExitCode::SUCCESS
        }
        Some(other) => {
            report_error(&format!("unknown command: {other}"));
            print_usage();
            ExitCode::FAILURE
        }
    }
}

fn run_version() -> ExitCode {
    let _ = writeln!(io::stdout(), "camera-hub {}", env!("CARGO_PKG_VERSION"));
    ExitCode::SUCCESS
}

fn print_usage() {
    let _ = writeln!(
        io::stdout(),
        "Usage: camera-hub [serve|reset-setup-token|version|help]"
    );
}

fn run_reset_setup_token() -> ExitCode {
    match reset_setup_token() {
        Ok(path) => {
            let _ = writeln!(io::stdout(), "{}", path.display());
            ExitCode::SUCCESS
        }
        Err(error) => {
            report_error(&error);
            ExitCode::FAILURE
        }
    }
}

fn reset_setup_token() -> Result<PathBuf, String> {
    let config = hub_config_from_env()?;
    let store = hub_store::Store::open(config.data_dir.join("hub.sqlite3"))
        .map_err(|error| format!("failed to open store: {error}"))?;
    hub_auth::reset_setup_token(&store, &config.setup_token_path)
        .map_err(|error| format!("failed to reset setup token: {error}"))
}

fn run_serve() -> ExitCode {
    let bind_text = env_or("CAMERA_HUB_BIND", DEFAULT_BIND);
    let bind: SocketAddr = match bind_text.parse() {
        Ok(address) => address,
        Err(error) => {
            report_error(&format!("invalid CAMERA_HUB_BIND '{bind_text}': {error}"));
            return ExitCode::FAILURE;
        }
    };
    let config = match hub_config_from_env() {
        Ok(config) => config,
        Err(error) => {
            report_error(&error);
            return ExitCode::FAILURE;
        }
    };
    logging::init(&config.data_dir.join("logs"));
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            report_error(&format!("failed to start tokio runtime: {error}"));
            return ExitCode::FAILURE;
        }
    };
    match runtime.block_on(serve(config, bind)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            report_error(&error);
            ExitCode::FAILURE
        }
    }
}

async fn serve(config: HubConfig, bind: SocketAddr) -> Result<(), String> {
    let state = AppState::initialize(config)
        .await
        .map_err(|error| format!("startup failed: {error}"))?;
    let listener = TcpListener::bind(bind)
        .await
        .map_err(|error| format!("failed to bind {bind}: {error}"))?;
    let local_addr = listener.local_addr().unwrap_or(bind);
    tracing::info!(address = %local_addr, version = env!("CARGO_PKG_VERSION"), "camera-hub listening");
    let router = hub_api::build_router(state.clone());
    let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
    let signal_state = state.clone();
    let signal_task = tokio::spawn(async move {
        wait_for_signal().await;
        tracing::info!("shutdown signal received");
        let _ = shutdown_tx.send(true);
        signal_state.shutdown().await;
    });
    let service = router.into_make_service_with_connect_info::<SocketAddr>();
    let server = axum::serve(listener, service).with_graceful_shutdown(async move {
        let _ = shutdown_rx.wait_for(|value| *value).await;
    });
    let result = server.await;
    let _ = signal_task.await;
    state.shutdown().await;
    match result {
        Ok(()) => {
            tracing::info!("camera-hub stopped");
            Ok(())
        }
        Err(error) => Err(format!("server error: {error}")),
    }
}

async fn wait_for_signal() {
    let mut terminate =
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(signal) => signal,
            Err(error) => {
                tracing::warn!(error = %error, "failed to install SIGTERM handler");
                let _ = tokio::signal::ctrl_c().await;
                return;
            }
        };
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = terminate.recv() => {}
    }
}

fn hub_config_from_env() -> Result<HubConfig, String> {
    let home = home_dir();
    let hub_dir = home.join(".local/share/camera-hub");
    let trusted_proxies_text = env_or("CAMERA_HUB_TRUSTED_PROXIES", "");
    let trusted_proxies = hub_api::parse_trusted_proxies(&trusted_proxies_text)
        .map_err(|error| format!("invalid CAMERA_HUB_TRUSTED_PROXIES: {error}"))?;
    Ok(HubConfig {
        data_dir: env_path_or("CAMERA_HUB_DATA_DIR", hub_dir.join("data")),
        web_dir: env_path_or("CAMERA_HUB_WEB_DIR", hub_dir.join("current/web")),
        setup_token_path: env_path_or("CAMERA_HUB_SETUP_TOKEN_PATH", hub_dir.join("setup-token")),
        ustreamer_bin: env_path_or(
            "CAMERA_HUB_USTREAMER_BIN",
            home.join(".local/bin/ustreamer"),
        ),
        ffmpeg_bin: env_path_or("CAMERA_HUB_FFMPEG_BIN", PathBuf::from(DEFAULT_FFMPEG_BIN)),
        v4l2_ctl_bin: PathBuf::from(env_or(
            "CAMERA_HUB_V4L2_CTL_BIN",
            HubConfig::DEFAULT_V4L2_CTL,
        )),
        port_base: HubConfig::DEFAULT_PORT_BASE,
        retry_interval: std::time::Duration::from_secs(30),
        trusted_proxies,
    })
}

fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .filter(|home| !home.is_empty())
        .map_or_else(|| PathBuf::from("."), PathBuf::from)
}

fn env_path_or(name: &str, default: PathBuf) -> PathBuf {
    match std::env::var(name) {
        Ok(value) if !value.trim().is_empty() => PathBuf::from(value),
        _ => default,
    }
}

fn env_or(name: &str, default: &str) -> String {
    std::env::var(name)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| default.to_owned())
}

#[allow(
    clippy::print_stderr,
    reason = "CLI error reporting to stderr before/without tracing"
)]
fn report_error(message: &str) {
    eprintln!("camera-hub: {message}");
}
