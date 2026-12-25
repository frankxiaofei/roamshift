mod api;
mod auth;
mod config;
mod db;
mod registry;
mod resolve;
mod scheduler;
mod state;

use anyhow::{Context, Result, bail};
use config::Config;
use db::{Database, migrations_dir};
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

    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("migrate") => migrate(args.next().as_deref()).await,
        Some("--help" | "-h") => {
            println!("roamshift-control [migrate up|down]");
            Ok(())
        }
        Some(other) => bail!("unknown argument {other}"),
        None => serve().await,
    }
}

async fn migrate(direction: Option<&str>) -> Result<()> {
    let url = std::env::var("DATABASE_URL").context("DATABASE_URL is required for migrate")?;
    let db = Database::connect(&url).await?;
    let dir = migrations_dir()?;
    let versions = match direction {
        Some("up") => db.migrate_up(&dir).await?,
        Some("down") => db.migrate_down(&dir).await?,
        _ => bail!("expected: roamshift-control migrate up|down"),
    };
    let now = db.now().await?;
    println!(
        "{}",
        serde_json::json!({
            "event": "migrate",
            "direction": direction,
            "versions": versions,
            "db_now": now.to_string(),
        })
    );
    Ok(())
}

async fn serve() -> Result<()> {
    let config = Config::from_env()?;
    if !config.bind.ip().is_loopback() && !config.allow_nonlocal {
        bail!(
            "refusing non-loopback bind {}; set ROAMSHIFT_ALLOW_NONLOCAL=1 only in an approved environment",
            config.bind
        );
    }

    let database = if let Ok(url) = std::env::var("DATABASE_URL") {
        let db = Database::connect(&url).await?;
        db.migrate_up(&migrations_dir()?).await?;
        db.ping().await?;
        Some(db)
    } else {
        None
    };

    let listener = TcpListener::bind(config.bind)
        .await
        .with_context(|| format!("bind {}", config.bind))?;
    let local = listener.local_addr()?;
    let state = api::AppState::new(config.clone(), local, database.clone());
    if let Some(database) = database {
        tokio::spawn(async move {
            loop {
                if let Err(error) = scheduler::tick(&database).await {
                    tracing::warn!(%error, "scheduler tick failed");
                }
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            }
        });
    }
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
