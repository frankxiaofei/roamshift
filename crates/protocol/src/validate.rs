use crate::PROTOCOL_VERSION;
use crate::error::{ProtocolError, Result};
use crate::ids::OpaqueId;
use crate::messages::*;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

pub fn require_protocol(protocol: &str) -> Result<()> {
    if protocol != PROTOCOL_VERSION {
        return Err(ProtocolError::invalid(
            "protocol",
            "unsupported protocol version",
        ));
    }
    Ok(())
}

pub fn require_rfc3339(field: &str, value: &str) -> Result<OffsetDateTime> {
    OffsetDateTime::parse(value, &Rfc3339)
        .map_err(|_| ProtocolError::invalid(field, "timestamp must be RFC 3339 with offset"))
}

pub fn require_digest(field: &str, value: &str) -> Result<()> {
    if value.len() != 64 || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(ProtocolError::invalid(
            field,
            "digest must be 64 lowercase or uppercase hex characters",
        ));
    }
    Ok(())
}

fn require_nonempty(field: &str, value: &str) -> Result<()> {
    if value.trim().is_empty() {
        return Err(ProtocolError::invalid(field, "must be nonempty"));
    }
    Ok(())
}

fn reject_secret_material(field: &str, value: &str) -> Result<()> {
    let lowered = value.to_ascii_lowercase();
    if lowered.contains("bearer ")
        || lowered.contains("-----begin")
        || lowered.contains("api_key")
        || lowered.contains("password=")
    {
        return Err(ProtocolError::invalid(
            field,
            "credential material is not allowed in protocol payloads",
        ));
    }
    Ok(())
}

pub fn validate_capability(capability: &CapabilityDecl) -> Result<()> {
    require_nonempty("capability_id", &capability.capability_id)?;
    require_nonempty("version", &capability.version)?;
    require_digest("schema_digest", &capability.schema_digest)?;
    require_nonempty("adapter", &capability.adapter)?;
    if capability.capability_id.contains('@') {
        return Err(ProtocolError::invalid(
            "capability_id",
            "capability id and version must be separate fields",
        ));
    }
    Ok(())
}

pub fn validate_create_agent(request: &CreateAgentRequest) -> Result<()> {
    require_protocol(&request.protocol)?;
    require_nonempty("name", &request.name)?;
    if request.capabilities.is_empty() {
        return Err(ProtocolError::invalid(
            "capabilities",
            "at least one capability is required",
        ));
    }
    for capability in &request.capabilities {
        validate_capability(capability)?;
    }
    Ok(())
}

pub fn validate_publish(request: &PublishReleaseRequest) -> Result<()> {
    require_protocol(&request.protocol)?;
    require_nonempty("expected_version", &request.expected_version)?;
    require_nonempty("review_ref", &request.review_ref)?;
    Ok(())
}

pub fn validate_register(request: &RegisterExecutorRequest) -> Result<()> {
    require_protocol(&request.protocol)?;
    OpaqueId::parse(request.start_id.as_str())?;
    if request.capability_versions.is_empty() {
        return Err(ProtocolError::invalid(
            "capability_versions",
            "executor must declare at least one capability version",
        ));
    }
    require_nonempty("environment", &request.environment)?;
    if request.capacity == 0 {
        return Err(ProtocolError::invalid(
            "capacity",
            "capacity must be positive",
        ));
    }
    require_nonempty("proof_ref", &request.proof_ref)?;
    reject_secret_material("proof_ref", &request.proof_ref)?;
    Ok(())
}

pub fn validate_register_response(response: &RegisterExecutorResponse) -> Result<()> {
    require_protocol(&response.protocol)?;
    OpaqueId::parse(response.executor_id.as_str())?;
    if response.session_epoch == 0 {
        return Err(ProtocolError::invalid(
            "session_epoch",
            "session epoch starts at 1",
        ));
    }
    if response.heartbeat_interval_ms == 0 {
        return Err(ProtocolError::invalid(
            "heartbeat_interval_ms",
            "heartbeat interval must be positive",
        ));
    }
    require_rfc3339("expires_at", &response.expires_at)?;
    Ok(())
}

pub fn validate_heartbeat(request: &HeartbeatRequest) -> Result<()> {
    require_protocol(&request.protocol)?;
    if request.session_epoch == 0 || request.seq == 0 {
        return Err(ProtocolError::invalid(
            "seq",
            "session epoch and heartbeat sequence start at 1",
        ));
    }
    require_digest("binary_digest", &request.binary_digest)?;
    require_digest("capability_digest", &request.capability_digest)?;
    Ok(())
}

pub fn validate_resource(resource: &ResourceRef) -> Result<()> {
    OpaqueId::parse(resource.ref_id.as_str())?;
    require_nonempty("version", &resource.version)?;
    require_digest("digest", &resource.digest)?;
    require_rfc3339("expires_at", &resource.expires_at)?;
    Ok(())
}

pub fn validate_resolve(request: &ResolveRouteRequest) -> Result<()> {
    require_protocol(&request.protocol)?;
    require_nonempty("capability_id", &request.capability_id)?;
    require_nonempty("capability_version", &request.capability_version)?;
    if request.resources.is_empty() {
        return Err(ProtocolError::invalid(
            "resources",
            "at least one resource reference is required",
        ));
    }
    for resource in &request.resources {
        validate_resource(resource)?;
    }
    if let Some(deadline) = &request.deadline {
        require_rfc3339("deadline", deadline)?;
    }
    if request.version_semantics == VersionSemantics::LatestLocal
        && request
            .resources
            .iter()
            .any(|resource| resource.scope != DataScope::LocalOnly)
    {
        return Err(ProtocolError::invalid(
            "resources",
            "latest local semantics cannot carry an exportable snapshot",
        ));
    }
    Ok(())
}

pub fn validate_resolve_response(response: &ResolveRouteResponse) -> Result<()> {
    require_protocol(&response.protocol)?;
    OpaqueId::parse(response.decision_id.as_str())?;
    require_rfc3339("expires_at", &response.expires_at)?;
    require_nonempty("policy_version", &response.policy_version)?;
    if response.reason_codes.is_empty() {
        return Err(ProtocolError::invalid(
            "reason_codes",
            "every decision must explain itself",
        ));
    }
    match response.outcome {
        RouteOutcome::Selected => {
            if response.selected_capability_version.is_none()
                || response.selected_executor_id.is_none()
            {
                return Err(ProtocolError::invalid(
                    "outcome",
                    "selected requires capability version and executor",
                ));
            }
        }
        RouteOutcome::Wait => {
            if response.wait_until.is_none() {
                return Err(ProtocolError::invalid(
                    "wait_until",
                    "wait requires a wake deadline",
                ));
            }
            require_rfc3339("wait_until", response.wait_until.as_deref().unwrap())?;
        }
        RouteOutcome::Clarify => {
            if response.clarify_fields.is_empty() {
                return Err(ProtocolError::invalid(
                    "clarify_fields",
                    "clarify requires the fields that affect execution",
                ));
            }
        }
        RouteOutcome::Deny => {}
    }
    Ok(())
}

pub fn validate_submit(request: &SubmitTaskRequest) -> Result<()> {
    require_protocol(&request.protocol)?;
    require_nonempty("idempotency_key", &request.idempotency_key)?;
    validate_resolve(&request.route)?;
    if request.route.capability_id.is_empty() {
        return Err(ProtocolError::invalid("route", "route is required"));
    }
    Ok(())
}

pub fn validate_claim(request: &ClaimRequest) -> Result<()> {
    require_protocol(&request.protocol)?;
    OpaqueId::parse(request.executor_id.as_str())?;
    if request.session_epoch == 0 {
        return Err(ProtocolError::invalid(
            "session_epoch",
            "session epoch starts at 1",
        ));
    }
    Ok(())
}

pub fn validate_envelope(envelope: &ExecutionEnvelope) -> Result<()> {
    require_protocol(&envelope.protocol)?;
    OpaqueId::parse(envelope.task_id.as_str())?;
    OpaqueId::parse(envelope.step_id.as_str())?;
    OpaqueId::parse(envelope.attempt_id.as_str())?;
    OpaqueId::parse(envelope.executor_id.as_str())?;
    if envelope.session_epoch == 0 || envelope.lease_epoch == 0 {
        return Err(ProtocolError::invalid(
            "lease_epoch",
            "session and lease epochs start at 1",
        ));
    }
    require_rfc3339("lease_until", &envelope.lease_until)?;
    require_nonempty("capability_version", &envelope.capability_version)?;
    for resource in &envelope.inputs {
        validate_resource(resource)?;
    }
    if let Some(deadline) = &envelope.deadline {
        require_rfc3339("deadline", deadline)?;
    }
    Ok(())
}

pub fn validate_report(report: &AttemptReport, effect: Effect) -> Result<()> {
    require_protocol(&report.protocol)?;
    OpaqueId::parse(report.attempt_id.as_str())?;
    if report.session_epoch == 0 || report.lease_epoch == 0 || report.seq == 0 {
        return Err(ProtocolError::invalid(
            "seq",
            "session, lease and report sequence start at 1",
        ));
    }
    require_nonempty("outcome", &report.outcome)?;
    if report.outcome == "succeeded" {
        match effect {
            Effect::Read => {
                if report.artifact_refs.is_empty() || report.artifact_digest.is_none() {
                    return Err(ProtocolError::invalid(
                        "artifact_refs",
                        "read success requires a verifiable artifact",
                    ));
                }
                require_digest(
                    "artifact_digest",
                    report.artifact_digest.as_deref().unwrap(),
                )?;
            }
            Effect::Write => {
                if report.receipt_ref.is_none() && report.downstream_ref.is_none() {
                    return Err(ProtocolError::invalid(
                        "receipt_ref",
                        "write success requires a downstream receipt",
                    ));
                }
            }
        }
    }
    Ok(())
}

pub fn validate_event(event: &TaskEvent) -> Result<()> {
    require_protocol(&event.protocol)?;
    OpaqueId::parse(event.task_id.as_str())?;
    if event.seq == 0 {
        return Err(ProtocolError::invalid("seq", "event sequence starts at 1"));
    }
    require_nonempty("event_type", &event.event_type)?;
    require_rfc3339("occurred_at", &event.occurred_at)?;
    Ok(())
}

pub fn validate_schedule(request: &ScheduleRequest) -> Result<()> {
    require_protocol(&request.protocol)?;
    require_nonempty("timezone", &request.timezone)?;
    require_nonempty("rule", &request.rule)?;
    validate_schedule_rule(&request.rule)
}

fn validate_schedule_rule(rule: &str) -> Result<()> {
    if let Some(stamp) = rule.strip_prefix("once:") {
        require_rfc3339("rule", stamp)?;
        return Ok(());
    }
    if let Some(seconds) = rule
        .strip_prefix("delay:")
        .or_else(|| rule.strip_prefix("every:"))
    {
        let seconds: u64 = seconds.parse().map_err(|_| {
            ProtocolError::invalid("rule", "delay and every rules must be whole seconds")
        })?;
        if !(1..=86400).contains(&seconds) {
            return Err(ProtocolError::invalid(
                "rule",
                "delay and every seconds must be 1..=86400",
            ));
        }
        return Ok(());
    }
    if let Some(clock) = rule.strip_prefix("daily:") {
        let Some((hour, minute)) = clock.split_once(':') else {
            return Err(ProtocolError::invalid(
                "rule",
                "daily rule must be daily:HH:MM",
            ));
        };
        let hour: u8 = hour
            .parse()
            .map_err(|_| ProtocolError::invalid("rule", "daily hour must be 00-23"))?;
        let minute: u8 = minute
            .parse()
            .map_err(|_| ProtocolError::invalid("rule", "daily minute must be 00-59"))?;
        if hour > 23 || minute > 59 || clock.len() != 5 {
            return Err(ProtocolError::invalid(
                "rule",
                "daily rule must be daily:HH:MM",
            ));
        }
        return Ok(());
    }
    Err(ProtocolError::invalid(
        "rule",
        "rule must be once:<rfc3339>, delay:<seconds>, every:<seconds>, or daily:HH:MM",
    ))
}

pub fn validate_handoff(request: &HandoffRequest) -> Result<()> {
    require_protocol(&request.protocol)?;
    OpaqueId::parse(request.schedule_id.as_str())?;
    require_nonempty("target_owner", &request.target_owner)?;
    require_rfc3339("cutover_at", &request.cutover_at)?;
    if request.owner_epoch == 0 || request.revision == 0 {
        return Err(ProtocolError::invalid(
            "revision",
            "owner epoch and revision start at 1",
        ));
    }
    Ok(())
}

pub fn parse_and_validate(kind: &str, raw: &str) -> Result<serde_json::Value> {
    let value: serde_json::Value =
        serde_json::from_str(raw).map_err(|err| ProtocolError::invalid("body", err.to_string()))?;
    match kind {
        "create_agent" => {
            let request: CreateAgentRequest = serde_json::from_value(value.clone())
                .map_err(|err| ProtocolError::invalid("body", err.to_string()))?;
            validate_create_agent(&request)?;
        }
        "publish" => {
            let request: PublishReleaseRequest = serde_json::from_value(value.clone())
                .map_err(|err| ProtocolError::invalid("body", err.to_string()))?;
            validate_publish(&request)?;
        }
        "register" => {
            let request: RegisterExecutorRequest = serde_json::from_value(value.clone())
                .map_err(|err| ProtocolError::invalid("body", err.to_string()))?;
            validate_register(&request)?;
        }
        "register_response" => {
            let response: RegisterExecutorResponse = serde_json::from_value(value.clone())
                .map_err(|err| ProtocolError::invalid("body", err.to_string()))?;
            validate_register_response(&response)?;
        }
        "heartbeat" => {
            let request: HeartbeatRequest = serde_json::from_value(value.clone())
                .map_err(|err| ProtocolError::invalid("body", err.to_string()))?;
            validate_heartbeat(&request)?;
        }
        "resolve" => {
            let request: ResolveRouteRequest = serde_json::from_value(value.clone())
                .map_err(|err| ProtocolError::invalid("body", err.to_string()))?;
            validate_resolve(&request)?;
        }
        "resolve_response" => {
            let response: ResolveRouteResponse = serde_json::from_value(value.clone())
                .map_err(|err| ProtocolError::invalid("body", err.to_string()))?;
            validate_resolve_response(&response)?;
        }
        "submit" => {
            let request: SubmitTaskRequest = serde_json::from_value(value.clone())
                .map_err(|err| ProtocolError::invalid("body", err.to_string()))?;
            validate_submit(&request)?;
        }
        "claim" => {
            let request: ClaimRequest = serde_json::from_value(value.clone())
                .map_err(|err| ProtocolError::invalid("body", err.to_string()))?;
            validate_claim(&request)?;
        }
        "envelope" => {
            let envelope: ExecutionEnvelope = serde_json::from_value(value.clone())
                .map_err(|err| ProtocolError::invalid("body", err.to_string()))?;
            validate_envelope(&envelope)?;
        }
        "report_read" => {
            let report: AttemptReport = serde_json::from_value(value.clone())
                .map_err(|err| ProtocolError::invalid("body", err.to_string()))?;
            validate_report(&report, Effect::Read)?;
        }
        "report_write" => {
            let report: AttemptReport = serde_json::from_value(value.clone())
                .map_err(|err| ProtocolError::invalid("body", err.to_string()))?;
            validate_report(&report, Effect::Write)?;
        }
        "event" => {
            let event: TaskEvent = serde_json::from_value(value.clone())
                .map_err(|err| ProtocolError::invalid("body", err.to_string()))?;
            validate_event(&event)?;
        }
        "schedule" => {
            let request: ScheduleRequest = serde_json::from_value(value.clone())
                .map_err(|err| ProtocolError::invalid("body", err.to_string()))?;
            validate_schedule(&request)?;
        }
        "handoff" => {
            let request: HandoffRequest = serde_json::from_value(value.clone())
                .map_err(|err| ProtocolError::invalid("body", err.to_string()))?;
            validate_handoff(&request)?;
        }
        other => {
            return Err(ProtocolError::invalid(
                "kind",
                format!("unknown message kind {other}"),
            ));
        }
    }
    Ok(value)
}
