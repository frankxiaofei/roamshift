use crate::auth::Identity;
use crate::db::Database;
use anyhow::Result;
use roamshift_core::router::{Candidate, Query};
use roamshift_protocol::messages::{ResolveRouteRequest, RouteOutcome, VersionSemantics};
use roamshift_protocol::validate::validate_resolve;
use sqlx::Row;
use uuid::Uuid;

pub async fn resolve(
    db: &Database,
    identity: &Identity,
    request: &ResolveRouteRequest,
) -> Result<serde_json::Value> {
    validate_resolve(request).map_err(|err| anyhow::anyhow!(err.public_reason))?;
    let rows = sqlx::query(
        "SELECT e.executor_id, e.environment, e.capacity, e.reserved
         FROM executor e
         WHERE e.tenant_id = $1 AND e.revoked_at IS NULL AND e.draining = FALSE
           AND e.last_seen_at > now() - interval '45 seconds'",
    )
    .bind(&identity.tenant_id)
    .fetch_all(db.pool())
    .await?;

    let mut candidates = Vec::new();
    for row in rows {
        let executor_id: String = row.get("executor_id");
        let environment: String = row.get("environment");
        let tools = if environment == "linux" {
            vec!["file.measure".into(), "linux".into(), "wc".into()]
        } else {
            vec!["file.measure".into(), "desktop".into(), "wc".into()]
        };
        candidates.push(Candidate {
            id: executor_id,
            account: identity.tenant_id.clone(),
            online: true,
            tools,
            transfer_bytes: if environment == "desktop" { 0 } else { 1 },
            estimated_ms: 10,
        });
    }

    let permitted: Vec<String> = candidates.iter().map(|item| item.id.clone()).collect();
    let requires = match request.version_semantics {
        VersionSemantics::LatestLocal => vec!["file.measure".into(), "desktop".into()],
        VersionSemantics::ApprovedSnapshot => vec!["file.measure".into()],
    };
    let query = Query {
        account: identity.tenant_id.clone(),
        requires,
        permitted,
        bound: if request.version_semantics == VersionSemantics::LatestLocal {
            candidates
                .iter()
                .find(|item| item.tools.iter().any(|tool| tool == "desktop"))
                .map(|item| item.id.clone())
        } else {
            None
        },
        prefer: None,
        remaining_ms: None,
        candidates,
    };
    let decision = query.decide()?;
    let now = db.now().await?;
    let expires = now + time::Duration::seconds(30);
    let (outcome, reasons): (RouteOutcome, Vec<String>) = if decision.selected.is_some() {
        (RouteOutcome::Selected, vec!["eligible".into()])
    } else if request.version_semantics == VersionSemantics::LatestLocal {
        (RouteOutcome::Wait, vec!["desktop_required".into()])
    } else if query.candidates.is_empty() {
        (RouteOutcome::Wait, vec!["no_live_executor".into()])
    } else {
        (RouteOutcome::Deny, vec!["no_eligible_executor".into()])
    };
    Ok(serde_json::json!({
        "protocol": "v1",
        "decision_id": format!("dec-{}", Uuid::new_v4().simple()),
        "outcome": outcome,
        "expires_at": expires.to_string(),
        "policy_version": "local-v1",
        "reason_codes": reasons,
        "selected_capability_version": decision.selected.as_ref().map(|_| request.capability_version.clone()),
        "selected_executor_id": decision.selected,
        "wait_until": if matches!(outcome, RouteOutcome::Wait) { Some(expires.to_string()) } else { None },
        "clarify_fields": [],
        "assessments": decision.assessments,
    }))
}
