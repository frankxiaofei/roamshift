use crate::config::Config;
use crate::db::Database;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde::Serialize;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use uuid::Uuid;

#[derive(Clone)]
pub struct AppState {
    inner: Arc<Inner>,
}

struct Inner {
    config: Config,
    addr: SocketAddr,
    stopping: AtomicBool,
    database: Option<Database>,
}

impl AppState {
    pub fn new(config: Config, addr: SocketAddr, database: Option<Database>) -> Self {
        Self {
            inner: Arc::new(Inner {
                config,
                addr,
                stopping: AtomicBool::new(false),
                database,
            }),
        }
    }

    pub fn mark_stopping(&self) {
        self.inner.stopping.store(true, Ordering::SeqCst);
    }
}

#[derive(Serialize)]
struct Health {
    status: &'static str,
    protocol: &'static str,
}

#[derive(Serialize)]
struct Ready {
    status: &'static str,
    addr: String,
    bind_scope: &'static str,
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/healthz", get(health))
        .route("/readyz", get(ready))
        .route("/v1/health", get(health))
        .with_state(state)
}

async fn health(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let mut response = Json(Health {
        status: if state.inner.stopping.load(Ordering::SeqCst) {
            "stopping"
        } else {
            "ok"
        },
        protocol: roamshift_protocol::PROTOCOL_VERSION,
    })
    .into_response();
    attach_trace(&headers, &mut response);
    response
}

async fn ready(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if state.inner.stopping.load(Ordering::SeqCst) {
        let mut response = (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(Ready {
                status: "stopping",
                addr: state.inner.addr.to_string(),
                bind_scope: "loopback",
            }),
        )
            .into_response();
        attach_trace(&headers, &mut response);
        return response;
    }
    if let Some(database) = &state.inner.database
        && database.ping().await.is_err()
    {
        let mut response = (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(Ready {
                status: "database_unavailable",
                addr: state.inner.addr.to_string(),
                bind_scope: "loopback",
            }),
        )
            .into_response();
        attach_trace(&headers, &mut response);
        return response;
    }
    let scope = if state.inner.config.bind.ip().is_loopback() {
        "loopback"
    } else {
        "nonlocal"
    };
    let status = if state.inner.database.is_some() {
        "ready"
    } else {
        "ready_no_database"
    };
    let mut response = Json(Ready {
        status,
        addr: state.inner.addr.to_string(),
        bind_scope: scope,
    })
    .into_response();
    attach_trace(&headers, &mut response);
    response
}

fn attach_trace(headers: &HeaderMap, response: &mut Response) {
    let trace = headers
        .get("x-request-id")
        .and_then(|value| value.to_str().ok())
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    if let Ok(value) = HeaderValue::from_str(&trace) {
        response.headers_mut().insert("x-request-id", value);
    }
}
