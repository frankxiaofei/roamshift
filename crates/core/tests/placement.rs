//! Real placement decisions against constructed requests. No substitutes or recorded replies.
use roamshift_core::directory::Request;
use roamshift_core::router::{Query, Reason};
use std::time::{SystemTime, UNIX_EPOCH};

fn query(requires: &[&str], candidates: serde_json::Value) -> Query {
    serde_json::from_value(serde_json::json!({
        "account": "501",
        "requires": requires,
        "permitted": ["desktop", "container"],
        "candidates": candidates,
    }))
    .expect("query")
}

fn nodes() -> serde_json::Value {
    serde_json::json!([
        {
            "id": "desktop",
            "account": "501",
            "online": true,
            "tools": ["wc", "Darwin", "local"],
            "transfer_bytes": 0,
            "estimated_ms": 10
        },
        {
            "id": "container",
            "account": "501",
            "online": true,
            "tools": ["wc", "Linux", "isolated"],
            "transfer_bytes": 2870,
            "estimated_ms": 40
        }
    ])
}

#[test]
fn prefers_zero_transfer_when_both_qualify() {
    let decision = query(&["wc"], nodes()).decide().expect("decide");
    assert_eq!(decision.selected.as_deref(), Some("desktop"));
}

#[test]
fn isolated_linux_selects_container() {
    let decision = query(&["wc", "Linux", "isolated"], nodes())
        .decide()
        .expect("decide");
    assert_eq!(decision.selected.as_deref(), Some("container"));
    assert_eq!(decision.assessments[0].reason, Reason::MissingCapability);
}

#[test]
fn impossible_capability_combination_selects_nobody() {
    let decision = query(&["local", "isolated"], nodes())
        .decide()
        .expect("decide");
    assert_eq!(decision.selected, None);
}

#[test]
fn live_mode_uses_real_clock_and_rejects_stale_ready_checks() {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_millis();
    let request: Request = serde_json::from_value(serde_json::json!({
        "query": {
            "account": "501",
            "requires": ["wc"],
            "permitted": ["desktop", "container"],
            "candidates": nodes(),
        },
        "checks": {
            "desktop": { "checked_at_ms": now.saturating_sub(60_000), "status": "ready" },
            "container": { "checked_at_ms": now, "status": "ready" }
        }
    }))
    .expect("request");
    let decision = request.decide().expect("decide-live");
    assert_eq!(decision.assessments[0].reason, Reason::StaleCheck);
    assert_eq!(decision.selected.as_deref(), Some("container"));
}
