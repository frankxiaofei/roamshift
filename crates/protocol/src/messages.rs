use crate::ids::OpaqueId;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Effect {
    Read,
    Write,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DataScope {
    LocalOnly,
    ApprovedSnapshot,
    Tenant,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VersionSemantics {
    LatestLocal,
    ApprovedSnapshot,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RouteOutcome {
    Selected,
    Clarify,
    Wait,
    Deny,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReleaseStatus {
    Draft,
    Published,
    Draining,
    Retired,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CapabilityDecl {
    pub capability_id: String,
    pub version: String,
    pub schema_digest: String,
    pub scope: DataScope,
    pub effect: Effect,
    pub adapter: String,
    pub cancel_supported: bool,
    pub receipt_supported: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateAgentRequest {
    pub protocol: String,
    pub name: String,
    pub capabilities: Vec<CapabilityDecl>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublishReleaseRequest {
    pub protocol: String,
    pub expected_version: String,
    pub review_ref: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegisterExecutorRequest {
    pub protocol: String,
    pub start_id: OpaqueId,
    pub capability_versions: Vec<String>,
    pub environment: String,
    pub capacity: u32,
    /// Device or workload proof reference. Raw credentials are forbidden.
    pub proof_ref: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegisterExecutorResponse {
    pub protocol: String,
    pub executor_id: OpaqueId,
    pub session_epoch: u64,
    pub heartbeat_interval_ms: u64,
    pub expires_at: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HeartbeatRequest {
    pub protocol: String,
    pub session_epoch: u64,
    pub seq: u64,
    pub free_slots: u32,
    pub binary_digest: String,
    pub capability_digest: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResourceRef {
    pub ref_id: OpaqueId,
    pub version: String,
    pub digest: String,
    pub scope: DataScope,
    pub expires_at: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResolveRouteRequest {
    pub protocol: String,
    pub capability_id: String,
    pub capability_version: String,
    pub resources: Vec<ResourceRef>,
    pub version_semantics: VersionSemantics,
    pub deadline: Option<String>,
    pub budget_units: Option<u64>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResolveRouteResponse {
    pub protocol: String,
    pub decision_id: OpaqueId,
    pub outcome: RouteOutcome,
    pub expires_at: String,
    pub policy_version: String,
    pub reason_codes: Vec<String>,
    pub selected_capability_version: Option<String>,
    pub selected_executor_id: Option<OpaqueId>,
    /// 选中执行器的环境。旧响应可以不带这个字段。
    #[serde(default)]
    pub selected_environment: Option<String>,
    pub wait_until: Option<String>,
    pub clarify_fields: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubmitTaskRequest {
    pub protocol: String,
    pub idempotency_key: String,
    pub route: ResolveRouteRequest,
    pub approval_binding: Option<String>,
    pub parent_step_id: Option<OpaqueId>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubmitTaskResponse {
    pub protocol: String,
    pub task_id: OpaqueId,
    pub state: String,
    pub state_version: u64,
    pub status_url: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClaimRequest {
    pub protocol: String,
    pub executor_id: OpaqueId,
    pub session_epoch: u64,
    pub free_slots: u32,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExecutionEnvelope {
    pub protocol: String,
    pub task_id: OpaqueId,
    pub step_id: OpaqueId,
    pub attempt_id: OpaqueId,
    pub executor_id: OpaqueId,
    pub session_epoch: u64,
    pub lease_epoch: u64,
    pub lease_until: String,
    pub capability_version: String,
    pub inputs: Vec<ResourceRef>,
    pub deadline: Option<String>,
    pub operation_id: Option<OpaqueId>,
    pub approval_binding: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttemptReport {
    pub protocol: String,
    pub attempt_id: OpaqueId,
    pub session_epoch: u64,
    pub lease_epoch: u64,
    pub seq: u64,
    pub outcome: String,
    pub downstream_ref: Option<String>,
    pub artifact_refs: Vec<OpaqueId>,
    pub receipt_ref: Option<String>,
    pub artifact_digest: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskEvent {
    pub protocol: String,
    pub task_id: OpaqueId,
    pub seq: u64,
    pub event_type: String,
    pub occurred_at: String,
    pub state_version: u64,
    pub payload_ref: Option<OpaqueId>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScheduleRequest {
    pub protocol: String,
    pub timezone: String,
    pub rule: String,
    pub version_semantics: VersionSemantics,
    pub grace_ms: u64,
    pub enabled: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HandoffRequest {
    pub protocol: String,
    pub schedule_id: OpaqueId,
    pub target_owner: String,
    pub cutover_at: String,
    pub owner_epoch: u64,
    pub revision: u64,
}
