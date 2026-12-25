use crate::auth::{self, Identity};
use crate::config::Config;
use crate::db::Database;
use crate::registry;
use crate::resolve;
use crate::scheduler;
use crate::state;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde::Serialize;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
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
        .route("/v1/agents", post(create_agent))
        .route("/v1/releases/{release_id}/publish", post(publish_release))
        .route("/v1/releases/{release_id}/drain", post(drain_release))
        .route("/v1/executors/register", post(register_executor))
        .route("/v1/executors", get(list_executors))
        .route("/v1/executors/{executor_id}/drain", post(drain_executor))
        .route(
            "/v1/executors/{executor_id}/heartbeat",
            post(heartbeat_executor),
        )
        .route("/v1/routes/resolve", post(resolve_route))
        .route("/v1/tasks", post(submit_task))
        .route("/v1/tasks/by-key/{request_key}", get(get_task_by_key))
        .route("/v1/tasks/{task_id}", get(get_task))
        .route("/v1/tasks/{task_id}/cancel", post(cancel_task))
        .route("/v1/tasks/{task_id}/events", get(list_task_events))
        .route("/v1/tasks/{task_id}/stream", get(stream_task_events))
        .route("/v1/schedules", post(create_schedule))
        .route(
            "/v1/schedules/{schedule_id}",
            get(get_schedule).patch(edit_schedule),
        )
        .route("/v1/schedules/{schedule_id}/pause", post(pause_schedule))
        .route("/v1/schedules/{schedule_id}/resume", post(resume_schedule))
        .route("/v1/schedules/{schedule_id}/cancel", post(cancel_schedule))
        .route("/v1/handoffs", post(prepare_handoff))
        .route("/v1/handoffs/{handoff_id}", get(get_handoff))
        .route("/v1/handoffs/{handoff_id}/commit", post(commit_handoff))
        .route("/v1/handoffs/{handoff_id}/abort", post(abort_handoff))
        .route("/v1/assignments/claim", post(claim_assignment))
        .route("/v1/attempts/{attempt_id}", get(get_attempt))
        .route("/v1/attempts/{attempt_id}/ack", post(ack_attempt))
        .route("/v1/attempts/{attempt_id}/renew", post(renew_attempt))
        .route("/v1/attempts/{attempt_id}/complete", post(complete_attempt))
        .route("/v1/attempts/{attempt_id}/fail", post(fail_attempt))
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

async fn create_agent(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(request): Json<roamshift_protocol::messages::CreateAgentRequest>,
) -> Response {
    let identity = match require_identity(&state, &headers, "create_agent").await {
        Ok(identity) => identity,
        Err(response) => return response,
    };
    let database = state.inner.database.as_ref().expect("database");
    match registry::create_agent(database, &identity, &request).await {
        Ok(body) => Json(body).into_response(),
        Err(error) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"code":"invalid_request","public_reason": error.to_string()})),
        )
            .into_response(),
    }
}

async fn publish_release(
    State(state): State<AppState>,
    Path(release_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    release_action(state, headers, release_id, "publish").await
}

async fn drain_release(
    State(state): State<AppState>,
    Path(release_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    release_action(state, headers, release_id, "drain").await
}

async fn release_action(
    state: AppState,
    headers: HeaderMap,
    release_id: String,
    action: &str,
) -> Response {
    let identity = match require_identity(&state, &headers, action).await {
        Ok(identity) => identity,
        Err(response) => return response,
    };
    let database = state.inner.database.as_ref().expect("database");
    let result = if action == "publish" {
        registry::publish(database, &identity, &release_id).await
    } else {
        registry::drain(database, &identity, &release_id).await
    };
    match result {
        Ok(body) => Json(body).into_response(),
        Err(error) => (
            StatusCode::CONFLICT,
            Json(serde_json::json!({"code":"conflict","public_reason": error.to_string()})),
        )
            .into_response(),
    }
}

async fn register_executor(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(request): Json<roamshift_protocol::messages::RegisterExecutorRequest>,
) -> Response {
    let identity = match require_identity(&state, &headers, "register_executor").await {
        Ok(identity) => identity,
        Err(response) => return response,
    };
    let database = state.inner.database.as_ref().expect("database");
    match registry::register_executor(database, &identity, &request).await {
        Ok(body) => Json(body).into_response(),
        Err(error) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"code":"invalid_request","public_reason": error.to_string()})),
        )
            .into_response(),
    }
}

async fn list_executors(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let identity = match require_identity(&state, &headers, "list_executors").await {
        Ok(identity) => identity,
        Err(response) => return response,
    };
    let database = state.inner.database.as_ref().expect("database");
    match registry::list_executors(database, &identity).await {
        Ok(body) => Json(body).into_response(),
        Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}

async fn drain_executor(
    State(state): State<AppState>,
    Path(executor_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let identity = match require_identity(&state, &headers, "drain_executor").await {
        Ok(identity) => identity,
        Err(response) => return response,
    };
    let database = state.inner.database.as_ref().expect("database");
    match registry::drain_executor(database, &identity, &executor_id).await {
        Ok(body) => Json(body).into_response(),
        Err(error) => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({"code":"not_found","public_reason": error.to_string()})),
        )
            .into_response(),
    }
}

async fn heartbeat_executor(
    State(state): State<AppState>,
    Path(executor_id): Path<String>,
    headers: HeaderMap,
    Json(request): Json<roamshift_protocol::messages::HeartbeatRequest>,
) -> Response {
    let identity = match require_identity(&state, &headers, "heartbeat").await {
        Ok(identity) => identity,
        Err(response) => return response,
    };
    if let Err(error) = roamshift_protocol::validate::validate_heartbeat(&request) {
        return (
            StatusCode::BAD_REQUEST,
            Json(
                serde_json::json!({"code":"invalid_request","public_reason": error.public_reason}),
            ),
        )
            .into_response();
    }
    let database = state.inner.database.as_ref().expect("database");
    match registry::heartbeat(
        database,
        &identity,
        &executor_id,
        request.session_epoch as i64,
        request.seq as i64,
    )
    .await
    {
        Ok(body) => Json(body).into_response(),
        Err(error) => (
            StatusCode::CONFLICT,
            Json(serde_json::json!({"code":"conflict","public_reason": error.to_string()})),
        )
            .into_response(),
    }
}

async fn resolve_route(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(request): Json<roamshift_protocol::messages::ResolveRouteRequest>,
) -> Response {
    let identity = match require_identity(&state, &headers, "resolve").await {
        Ok(identity) => identity,
        Err(response) => return response,
    };
    let database = state.inner.database.as_ref().expect("database");
    match resolve::resolve(database, &identity, &request).await {
        Ok(body) => Json(body).into_response(),
        Err(error) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"code":"invalid_request","public_reason": error.to_string()})),
        )
            .into_response(),
    }
}

async fn submit_task(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(payload): Json<serde_json::Value>,
) -> Response {
    let identity = match require_identity(&state, &headers, "submit_task").await {
        Ok(identity) => identity,
        Err(response) => return response,
    };
    let Some(request_key) = payload.get("idempotency_key").and_then(|v| v.as_str()) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"code":"invalid_request","public_reason":"idempotency_key required"})),
        )
            .into_response();
    };
    let Some(input_digest) = payload.get("input_digest").and_then(|v| v.as_str()) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"code":"invalid_request","public_reason":"input_digest required"})),
        )
            .into_response();
    };
    let database = state.inner.database.as_ref().expect("database");
    match state::submit_task(database, &identity, request_key, &payload, input_digest).await {
        Ok(body) => (StatusCode::ACCEPTED, Json(body)).into_response(),
        Err(error) if error.to_string().contains("conflict") => (
            StatusCode::CONFLICT,
            Json(serde_json::json!({"code":"conflict","public_reason":"idempotency conflict"})),
        )
            .into_response(),
        Err(error) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"code":"invalid_request","public_reason": error.to_string()})),
        )
            .into_response(),
    }
}

async fn create_schedule(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(payload): Json<serde_json::Value>,
) -> Response {
    let identity = match require_identity(&state, &headers, "create_schedule").await {
        Ok(identity) => identity,
        Err(response) => return response,
    };
    let database = state.inner.database.as_ref().expect("database");
    match scheduler::create_schedule(database, &identity, &payload).await {
        Ok(body) => (StatusCode::CREATED, Json(body)).into_response(),
        Err(error) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"code":"invalid_request","public_reason": error.to_string()})),
        )
            .into_response(),
    }
}

async fn get_schedule(
    State(state): State<AppState>,
    Path(schedule_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let identity = match require_identity(&state, &headers, "get_schedule").await {
        Ok(identity) => identity,
        Err(response) => return response,
    };
    let database = state.inner.database.as_ref().expect("database");
    match scheduler::get_schedule(database, &identity, &schedule_id).await {
        Ok(Some(body)) => Json(body).into_response(),
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}

fn schedule_error(error: anyhow::Error) -> Response {
    let text = error.to_string();
    let status = if text.contains("not found") {
        StatusCode::NOT_FOUND
    } else if text.contains("conflict") {
        StatusCode::CONFLICT
    } else {
        StatusCode::BAD_REQUEST
    };
    let code = if status == StatusCode::NOT_FOUND {
        "not_found"
    } else if status == StatusCode::CONFLICT {
        "conflict"
    } else {
        "invalid_request"
    };
    (
        status,
        Json(serde_json::json!({"code": code, "public_reason": text})),
    )
        .into_response()
}

async fn edit_schedule(
    State(state): State<AppState>,
    Path(schedule_id): Path<String>,
    headers: HeaderMap,
    Json(payload): Json<serde_json::Value>,
) -> Response {
    schedule_write(state, headers, schedule_id, payload, "edit").await
}

async fn pause_schedule(
    State(state): State<AppState>,
    Path(schedule_id): Path<String>,
    headers: HeaderMap,
    Json(payload): Json<serde_json::Value>,
) -> Response {
    schedule_write(state, headers, schedule_id, payload, "pause").await
}

async fn resume_schedule(
    State(state): State<AppState>,
    Path(schedule_id): Path<String>,
    headers: HeaderMap,
    Json(payload): Json<serde_json::Value>,
) -> Response {
    schedule_write(state, headers, schedule_id, payload, "resume").await
}

async fn cancel_schedule(
    State(state): State<AppState>,
    Path(schedule_id): Path<String>,
    headers: HeaderMap,
    Json(payload): Json<serde_json::Value>,
) -> Response {
    schedule_write(state, headers, schedule_id, payload, "cancel").await
}

async fn schedule_write(
    state: AppState,
    headers: HeaderMap,
    schedule_id: String,
    payload: serde_json::Value,
    action: &str,
) -> Response {
    let identity = match require_identity(&state, &headers, action).await {
        Ok(identity) => identity,
        Err(response) => return response,
    };
    let database = state.inner.database.as_ref().expect("database");
    let result = match action {
        "pause" => scheduler::pause_schedule(database, &identity, &schedule_id, &payload).await,
        "resume" => scheduler::resume_schedule(database, &identity, &schedule_id, &payload).await,
        "cancel" => scheduler::cancel_schedule(database, &identity, &schedule_id, &payload).await,
        _ => scheduler::edit_schedule(database, &identity, &schedule_id, &payload).await,
    };
    match result {
        Ok(body) => Json(body).into_response(),
        Err(error) => schedule_error(error),
    }
}

async fn prepare_handoff(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(payload): Json<serde_json::Value>,
) -> Response {
    let identity = match require_identity(&state, &headers, "prepare_handoff").await {
        Ok(identity) => identity,
        Err(response) => return response,
    };
    let database = state.inner.database.as_ref().expect("database");
    match scheduler::prepare_handoff(database, &identity, &payload).await {
        Ok(body) => (StatusCode::CREATED, Json(body)).into_response(),
        Err(error) => schedule_error(error),
    }
}

async fn get_handoff(
    State(state): State<AppState>,
    Path(handoff_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let identity = match require_identity(&state, &headers, "get_handoff").await {
        Ok(identity) => identity,
        Err(response) => return response,
    };
    let database = state.inner.database.as_ref().expect("database");
    match scheduler::get_handoff(database, &identity, &handoff_id).await {
        Ok(Some(body)) => Json(body).into_response(),
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}

async fn commit_handoff(
    State(state): State<AppState>,
    Path(handoff_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    handoff_finish(state, headers, handoff_id, true).await
}

async fn abort_handoff(
    State(state): State<AppState>,
    Path(handoff_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    handoff_finish(state, headers, handoff_id, false).await
}

async fn handoff_finish(
    state: AppState,
    headers: HeaderMap,
    handoff_id: String,
    commit: bool,
) -> Response {
    let identity = match require_identity(&state, &headers, "finish_handoff").await {
        Ok(identity) => identity,
        Err(response) => return response,
    };
    let database = state.inner.database.as_ref().expect("database");
    let result = if commit {
        scheduler::commit_handoff(database, &identity, &handoff_id).await
    } else {
        scheduler::abort_handoff(database, &identity, &handoff_id).await
    };
    match result {
        Ok(body) => Json(body).into_response(),
        Err(error) => schedule_error(error),
    }
}

async fn get_task_by_key(
    State(state): State<AppState>,
    Path(request_key): Path<String>,
    headers: HeaderMap,
) -> Response {
    let identity = match require_identity(&state, &headers, "get_task_by_key").await {
        Ok(identity) => identity,
        Err(response) => return response,
    };
    let database = state.inner.database.as_ref().expect("database");
    match state::get_task_by_key(database, &identity, &request_key).await {
        Ok(Some(body)) => Json(body).into_response(),
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}

async fn cancel_task(
    State(state): State<AppState>,
    Path(task_id): Path<String>,
    headers: HeaderMap,
    Json(payload): Json<serde_json::Value>,
) -> Response {
    let identity = match require_identity(&state, &headers, "cancel_task").await {
        Ok(identity) => identity,
        Err(response) => return response,
    };
    let database = state.inner.database.as_ref().expect("database");
    match state::cancel_task(
        database,
        &identity,
        &task_id,
        payload
            .get("state_version")
            .and_then(|value| value.as_i64()),
    )
    .await
    {
        Ok(body) => Json(body).into_response(),
        Err(error) => schedule_error(error),
    }
}

async fn get_attempt(
    State(state): State<AppState>,
    Path(attempt_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let identity = match require_identity(&state, &headers, "get_attempt").await {
        Ok(identity) => identity,
        Err(response) => return response,
    };
    let database = state.inner.database.as_ref().expect("database");
    match state::get_attempt(database, &identity, &attempt_id).await {
        Ok(Some(body)) => Json(body).into_response(),
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}

async fn ack_attempt(
    State(state): State<AppState>,
    Path(attempt_id): Path<String>,
    headers: HeaderMap,
    Json(payload): Json<serde_json::Value>,
) -> Response {
    attempt_lease_write(state, headers, attempt_id, payload, true).await
}

async fn renew_attempt(
    State(state): State<AppState>,
    Path(attempt_id): Path<String>,
    headers: HeaderMap,
    Json(payload): Json<serde_json::Value>,
) -> Response {
    attempt_lease_write(state, headers, attempt_id, payload, false).await
}

async fn attempt_lease_write(
    state: AppState,
    headers: HeaderMap,
    attempt_id: String,
    payload: serde_json::Value,
    ack: bool,
) -> Response {
    let identity = match require_identity(&state, &headers, if ack { "ack" } else { "renew" }).await
    {
        Ok(identity) => identity,
        Err(response) => return response,
    };
    let database = state.inner.database.as_ref().expect("database");
    let session_epoch = payload
        .get("session_epoch")
        .and_then(|value| value.as_i64())
        .unwrap_or(0);
    let lease_epoch = payload
        .get("lease_epoch")
        .and_then(|value| value.as_i64())
        .unwrap_or(0);
    let result = if ack {
        state::ack_attempt(database, &identity, &attempt_id, session_epoch, lease_epoch).await
    } else {
        state::renew_attempt(database, &identity, &attempt_id, session_epoch, lease_epoch).await
    };
    match result {
        Ok(body) => Json(body).into_response(),
        Err(error) => schedule_error(error),
    }
}

async fn get_task(
    State(state): State<AppState>,
    Path(task_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let identity = match require_identity(&state, &headers, "get_task").await {
        Ok(identity) => identity,
        Err(response) => return response,
    };
    let database = state.inner.database.as_ref().expect("database");
    match state::get_task(database, &identity, &task_id).await {
        Ok(Some(body)) => Json(body).into_response(),
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}

#[derive(Deserialize)]
struct EventQuery {
    after: Option<i64>,
}

fn event_cursor(headers: &HeaderMap, query: &EventQuery) -> i64 {
    if let Some(after) = query.after {
        return after.max(0);
    }
    headers
        .get("last-event-id")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<i64>().ok())
        .unwrap_or(0)
        .max(0)
}

async fn list_task_events(
    State(state): State<AppState>,
    Path(task_id): Path<String>,
    Query(query): Query<EventQuery>,
    headers: HeaderMap,
) -> Response {
    let identity = match require_identity(&state, &headers, "list_task_events").await {
        Ok(identity) => identity,
        Err(response) => return response,
    };
    let database = state.inner.database.as_ref().expect("database");
    match state::list_task_events(
        database,
        &identity,
        &task_id,
        event_cursor(&headers, &query),
    )
    .await
    {
        Ok(Some(body)) => Json(body).into_response(),
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}

async fn stream_task_events(
    State(state): State<AppState>,
    Path(task_id): Path<String>,
    Query(query): Query<EventQuery>,
    headers: HeaderMap,
) -> Response {
    let identity = match require_identity(&state, &headers, "stream_task_events").await {
        Ok(identity) => identity,
        Err(response) => return response,
    };
    let Some(database) = state.inner.database.clone() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let after = event_cursor(&headers, &query);
    match state::list_task_events(&database, &identity, &task_id, after).await {
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
        Ok(Some(_)) => {}
    }
    let (sender, receiver) = mpsc::channel::<Result<Event, std::convert::Infallible>>(16);
    tokio::spawn(async move {
        let mut cursor = after;
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(120);
        loop {
            let listed = state::list_task_events(&database, &identity, &task_id, cursor).await;
            let Ok(Some(body)) = listed else {
                break;
            };
            if let Some(events) = body.get("events").and_then(|value| value.as_array()) {
                for event in events {
                    let seq = event
                        .get("seq")
                        .and_then(|value| value.as_i64())
                        .unwrap_or(cursor);
                    let kind = event
                        .get("event_type")
                        .and_then(|value| value.as_str())
                        .unwrap_or("message");
                    let payload = Event::default()
                        .id(seq.to_string())
                        .event(kind)
                        .data(event.to_string());
                    if sender.send(Ok(payload)).await.is_err() {
                        return;
                    }
                    cursor = seq;
                }
            }
            let task = state::get_task(&database, &identity, &task_id)
                .await
                .ok()
                .flatten();
            let terminal = task
                .as_ref()
                .and_then(|value| value.get("state"))
                .and_then(|value| value.as_str())
                .is_some_and(|state| matches!(state, "succeeded" | "failed" | "expired"));
            if terminal || tokio::time::Instant::now() >= deadline {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(400)).await;
        }
    });
    Sse::new(ReceiverStream::new(receiver))
        .keep_alive(KeepAlive::default())
        .into_response()
}

async fn claim_assignment(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(payload): Json<serde_json::Value>,
) -> Response {
    let identity = match require_identity(&state, &headers, "claim").await {
        Ok(identity) => identity,
        Err(response) => return response,
    };
    let Some(executor_id) = payload.get("executor_id").and_then(|v| v.as_str()) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let Some(session_epoch) = payload.get("session_epoch").and_then(|v| v.as_i64()) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let database = state.inner.database.as_ref().expect("database");
    match state::claim(database, &identity, executor_id, session_epoch).await {
        Ok(Some(body)) => Json(body).into_response(),
        Ok(None) => StatusCode::NO_CONTENT.into_response(),
        Err(error) => (
            StatusCode::CONFLICT,
            Json(serde_json::json!({"code":"conflict","public_reason": error.to_string()})),
        )
            .into_response(),
    }
}

async fn fail_attempt(
    State(state): State<AppState>,
    Path(attempt_id): Path<String>,
    headers: HeaderMap,
    Json(payload): Json<serde_json::Value>,
) -> Response {
    let identity = match require_identity(&state, &headers, "fail").await {
        Ok(identity) => identity,
        Err(response) => return response,
    };
    let database = state.inner.database.as_ref().expect("database");
    match state::fail_attempt(
        database,
        &identity,
        &attempt_id,
        payload
            .get("session_epoch")
            .and_then(|v| v.as_i64())
            .unwrap_or(0),
        payload
            .get("lease_epoch")
            .and_then(|v| v.as_i64())
            .unwrap_or(0),
    )
    .await
    {
        Ok(body) => Json(body).into_response(),
        Err(error) => (
            StatusCode::CONFLICT,
            Json(serde_json::json!({"code":"conflict","public_reason": error.to_string()})),
        )
            .into_response(),
    }
}

async fn complete_attempt(
    State(state): State<AppState>,
    Path(attempt_id): Path<String>,
    headers: HeaderMap,
    Json(payload): Json<serde_json::Value>,
) -> Response {
    let identity = match require_identity(&state, &headers, "complete").await {
        Ok(identity) => identity,
        Err(response) => return response,
    };
    let database = state.inner.database.as_ref().expect("database");
    match state::complete(
        database,
        &identity,
        state::CompleteReport {
            attempt_id: &attempt_id,
            session_epoch: payload
                .get("session_epoch")
                .and_then(|v| v.as_i64())
                .unwrap_or(0),
            lease_epoch: payload
                .get("lease_epoch")
                .and_then(|v| v.as_i64())
                .unwrap_or(0),
            artifact_digest: payload
                .get("artifact_digest")
                .and_then(|v| v.as_str())
                .unwrap_or(""),
            lines: payload.get("lines").and_then(|v| v.as_i64()).unwrap_or(-1),
            bytes: payload.get("bytes").and_then(|v| v.as_i64()).unwrap_or(-1),
            answer: payload.get("answer").and_then(|v| v.as_str()),
        },
    )
    .await
    {
        Ok(body) => Json(body).into_response(),
        Err(error) => (
            StatusCode::CONFLICT,
            Json(serde_json::json!({"code":"conflict","public_reason": error.to_string()})),
        )
            .into_response(),
    }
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
