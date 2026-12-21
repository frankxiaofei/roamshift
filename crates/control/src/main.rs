mod api;
mod config;

use anyhow::{Context, Result, bail};
use config::Config;
use tokio::net::TcpListener;
use tokio::signal;
use tracing::info;

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .json()
        .with_writer(std::io::stderr)
        .init();

    let config = Config::from_env()?;
    if !config.bind.ip().is_loopback() && !config.allow_nonlocal {
        bail!(
            "refusing non-loopback bind {}; set ROAMSHIFT_ALLOW_NONLOCAL=1 only in an approved environment",
            config.bind
        );
    }

    let listener = TcpListener::bind(config.bind)
        .await
        .with_context(|| format!("bind {}", config.bind))?;
    let local = listener.local_addr()?;
    let state = api::AppState::new(config.clone(), local);
    let app = api::router(state.clone());

    println!(
        "{}",
        serde_json::json!({
            "event": "listening",
            "addr": local.to_string(),
            "protocol": roamshift_protocol::PROTOCOL_VERSION,
        })
    );
    info!(addr = %local, "control service listening");

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown(state))
        .await?;
    info!("control service stopped");
    Ok(())
}

async fn shutdown(state: api::AppState) {
    let ctrl_c = async {
        signal::ctrl_c().await.expect("ctrl_c handler");
    };
    #[cfg(unix)]
    let terminate = async {
        signal::unix::signal(signal::unix::SignalKind::terminate())
            .expect("sigterm handler")
            .recv()
            .await;
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {}
        _ = terminate => {}
    }
    state.mark_stopping();
}
