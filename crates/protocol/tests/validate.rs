use roamshift_protocol::PROTOCOL_VERSION;
use roamshift_protocol::messages::*;
use roamshift_protocol::validate::*;
use time::format_description::well_known::Rfc3339;
use time::{Duration, OffsetDateTime};

fn digest() -> String {
    "a".repeat(64)
}

fn later() -> String {
    (OffsetDateTime::now_utc() + Duration::hours(1))
        .format(&Rfc3339)
        .unwrap()
}

fn resource(scope: DataScope) -> ResourceRef {
    ResourceRef {
        ref_id: roamshift_protocol::ids::OpaqueId::parse("file.lock").unwrap(),
        version: "1".into(),
        digest: digest(),
        scope,
        expires_at: later(),
    }
}

#[test]
fn register_rejects_embedded_bearer_token() {
    let request = RegisterExecutorRequest {
        protocol: PROTOCOL_VERSION.into(),
        start_id: roamshift_protocol::ids::OpaqueId::parse("start-1").unwrap(),
        capability_versions: vec!["file.measure@1".into()],
        environment: "linux".into(),
        capacity: 1,
        proof_ref: "Bearer abc.def".into(),
    };
    let error = validate_register(&request).unwrap_err();
    assert_eq!(error.field.as_deref(), Some("proof_ref"));
}

#[test]
fn latest_local_cannot_travel_as_snapshot() {
    let request = ResolveRouteRequest {
        protocol: PROTOCOL_VERSION.into(),
        capability_id: "file.measure".into(),
        capability_version: "1".into(),
        resources: vec![resource(DataScope::ApprovedSnapshot)],
        version_semantics: VersionSemantics::LatestLocal,
        deadline: Some(later()),
        budget_units: None,
    };
    assert!(validate_resolve(&request).is_err());
}

#[test]
fn selected_response_requires_executor() {
    let response = ResolveRouteResponse {
        protocol: PROTOCOL_VERSION.into(),
        decision_id: roamshift_protocol::ids::OpaqueId::parse("dec-1").unwrap(),
        outcome: RouteOutcome::Selected,
        expires_at: later(),
        policy_version: "p1".into(),
        reason_codes: vec!["eligible".into()],
        selected_capability_version: Some("1".into()),
        selected_executor_id: None,
        selected_environment: None,
        wait_until: None,
        clarify_fields: vec![],
    };
    assert!(validate_resolve_response(&response).is_err());
}

#[test]
fn read_success_requires_artifact_digest() {
    let report = AttemptReport {
        protocol: PROTOCOL_VERSION.into(),
        attempt_id: roamshift_protocol::ids::OpaqueId::parse("att-1").unwrap(),
        session_epoch: 1,
        lease_epoch: 1,
        seq: 1,
        outcome: "succeeded".into(),
        downstream_ref: None,
        artifact_refs: vec![],
        receipt_ref: None,
        artifact_digest: None,
    };
    assert!(validate_report(&report, Effect::Read).is_err());
}

#[test]
fn unknown_fields_are_rejected() {
    let raw = r#"{"protocol":"v1","name":"hermes","capabilities":[],"extra":true}"#;
    assert!(parse_and_validate("create_agent", raw).is_err());
}

#[test]
fn schedule_accepts_calendar_rules_and_rejects_unknown() {
    let mut request = ScheduleRequest {
        protocol: PROTOCOL_VERSION.into(),
        timezone: "Asia/Shanghai".into(),
        rule: "daily:09:30".into(),
        version_semantics: VersionSemantics::ApprovedSnapshot,
        grace_ms: 60_000,
        enabled: true,
    };
    assert!(validate_schedule(&request).is_ok());
    request.rule = "every:60".into();
    assert!(validate_schedule(&request).is_ok());
    request.rule = "weekly:monday".into();
    assert!(validate_schedule(&request).is_err());
    request.rule = "daily:9:30".into();
    assert!(validate_schedule(&request).is_err());
}
