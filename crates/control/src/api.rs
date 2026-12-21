use crate::auth::{self, Identity};
use crate::config::Config;
use crate::db::Database;
use axum::extract::{Path, State};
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
        .route("/v1/objects/{object_id}", get(get_object))
        .route("/v1/devices/{device_id}", get(get_device))
        .with_state(state)
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .filter(|value| !value.is_empty())
}

async fn require_identity(
    state: &AppState,
    headers: &HeaderMap,
    action: &str,
) -> Result<Identity, Response> {
    let Some(database) = &state.inner.database else {
        return Err((
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({"code":"unavailable","public_reason":"database is required"})),
        )
            .into_response());
    };
    let Some(token) = bearer(headers) else {
        let _ = auth::audit(database, None, action, "denied", "missing bearer token").await;
        return Err((
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({"code":"unauthenticated","public_reason":"missing bearer token"})),
        )
            .into_response());
    };
    match auth::authenticate(database, token).await {
        Ok(Some(identity)) => Ok(identity),
        Ok(None) => {
            let _ = auth::audit(database, None, action, "denied", "unknown token").await;
            Err((
                StatusCode::UNAUTHORIZED,
                Json(serde_json::json!({"code":"unauthenticated","public_reason":"unknown token"})),
            )
                .into_response())
        }
        Err(_) => Err((
            StatusCode::SERVICE_UNAVAILABLE,
            Json(
                serde_json::json!({"code":"unavailable","public_reason":"identity lookup failed"}),
            ),
        )
            .into_response()),
    }
}

async fn get_object(
    State(state): State<AppState>,
    Path(object_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let identity = match require_identity(&state, &headers, "read_object").await {
        Ok(identity) => identity,
        Err(response) => return response,
    };
    let database = state.inner.database.as_ref().expect("database");
    match auth::load_private_object(database, &identity, &object_id).await {
        Ok(Some(found)) => {
            let _ = auth::audit(
                database,
                Some(&identity),
                "read_object",
                "allowed",
                "visible",
            )
            .await;
            Json(serde_json::json!({"object_id": found, "subject_kind": identity.kind}))
                .into_response()
        }
        Ok(None) => {
            let _ = auth::audit(
                database,
                Some(&identity),
                "read_object",
                "denied",
                "object is not visible",
            )
            .await;
            (
                StatusCode::NOT_FOUND,
                Json(
                    serde_json::json!({"code":"not_found","public_reason":"object is not visible"}),
                ),
            )
                .into_response()
        }
        Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}

async fn get_device(
    State(state): State<AppState>,
    Path(device_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let identity = match require_identity(&state, &headers, "read_device").await {
        Ok(identity) => identity,
        Err(response) => return response,
    };
    let database = state.inner.database.as_ref().expect("database");
    match auth::device_bound(database, &identity, &device_id).await {
        Ok(true) => {
            Json(serde_json::json!({"device_id": device_id, "bound": true})).into_response()
        }
        Ok(false) => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({"code":"not_found","public_reason":"device is not bound"})),
        )
            .into_response(),
        Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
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
