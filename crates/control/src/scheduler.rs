use crate::auth::Identity;
use crate::db::Database;
use crate::state;
use anyhow::{Result, bail};
use roamshift_protocol::validate::validate_schedule;
use sqlx::Row;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use time_tz::{OffsetDateTimeExt, PrimitiveDateTimeExt};
use uuid::Uuid;

pub async fn create_schedule(
    db: &Database,
    identity: &Identity,
    request: &serde_json::Value,
) -> Result<serde_json::Value> {
    let parsed: roamshift_protocol::messages::ScheduleRequest =
        serde_json::from_value(serde_json::json!({
            "protocol": request.get("protocol").cloned().unwrap_or(serde_json::json!("v1")),
            "timezone": request.get("timezone").cloned().unwrap_or(serde_json::json!("UTC")),
            "rule": request.get("rule").cloned().unwrap_or(serde_json::json!("")),
            "version_semantics": request
                .get("version_semantics")
                .cloned()
                .unwrap_or(serde_json::json!("approved_snapshot")),
            "grace_ms": request.get("grace_ms").cloned().unwrap_or(serde_json::json!(60000)),
            "enabled": request.get("enabled").cloned().unwrap_or(serde_json::json!(true)),
        }))
        .map_err(|err| anyhow::anyhow!(err.to_string()))?;
    validate_schedule(&parsed).map_err(|err| anyhow::anyhow!(err.public_reason))?;
    let input_digest = request
        .get("input_digest")
        .and_then(|value| value.as_str())
        .ok_or_else(|| anyhow::anyhow!("input_digest required"))?;
    let now = db.now().await?;
    let next_fire_at = next_fire_at(&parsed.rule, &parsed.timezone, now)?;
    let schedule_id = format!("sch-{}", Uuid::new_v4().simple());
    let semantics = match parsed.version_semantics {
        roamshift_protocol::messages::VersionSemantics::LatestLocal => "latest_local",
        roamshift_protocol::messages::VersionSemantics::ApprovedSnapshot => "approved_snapshot",
    };
    let mut payload = request.clone();
    payload["version_semantics"] = serde_json::json!(semantics);
    payload["capability"] = serde_json::json!(
        request
            .get("capability")
            .and_then(|value| value.as_str())
            .unwrap_or("file.measure@1")
    );
    sqlx::query(
        "INSERT INTO schedule (
            tenant_id, schedule_id, subject_id, timezone, rule, version_semantics, grace_ms,
            enabled, owner, owner_epoch, revision, next_fire_at, payload, input_digest
        ) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,'cloud',1,1,$9,$10,$11)",
    )
    .bind(&identity.tenant_id)
    .bind(&schedule_id)
    .bind(&identity.subject_id)
    .bind(&parsed.timezone)
    .bind(&parsed.rule)
    .bind(semantics)
    .bind(parsed.grace_ms as i64)
    .bind(parsed.enabled)
    .bind(next_fire_at)
    .bind(&payload)
    .bind(input_digest)
    .execute(db.pool())
    .await?;
    get_schedule(db, identity, &schedule_id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("schedule missing after insert"))
}

pub async fn get_schedule(
    db: &Database,
    identity: &Identity,
    schedule_id: &str,
) -> Result<Option<serde_json::Value>> {
    let row = sqlx::query(
        "SELECT schedule_id, timezone, rule, version_semantics, grace_ms, enabled, cancelled, owner,
                owner_epoch, revision, next_fire_at, payload, input_digest, handoff_id
         FROM schedule
         WHERE tenant_id = $1 AND subject_id = $2 AND schedule_id = $3",
    )
    .bind(&identity.tenant_id)
    .bind(&identity.subject_id)
    .bind(schedule_id)
    .fetch_optional(db.pool())
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let occurrence = sqlx::query(
        "SELECT fire_at_utc, task_id, outcome
         FROM occurrence
         WHERE tenant_id = $1 AND schedule_id = $2
         ORDER BY fire_at_utc DESC LIMIT 1",
    )
    .bind(&identity.tenant_id)
    .bind(schedule_id)
    .fetch_optional(db.pool())
    .await?;
    let task_id = occurrence
        .as_ref()
        .and_then(|item| item.get::<Option<String>, _>("task_id"));
    let task = if let Some(task_id) = task_id.as_deref() {
        state::get_task(db, identity, task_id).await?
    } else {
        None
    };
    Ok(Some(serde_json::json!({
        "schedule_id": row.get::<String, _>("schedule_id"),
        "timezone": row.get::<String, _>("timezone"),
        "rule": row.get::<String, _>("rule"),
        "version_semantics": row.get::<String, _>("version_semantics"),
        "grace_ms": row.get::<i64, _>("grace_ms"),
        "enabled": row.get::<bool, _>("enabled"),
        "cancelled": row.get::<bool, _>("cancelled"),
        "handoff_id": row.get::<Option<String>, _>("handoff_id"),
        "owner": row.get::<String, _>("owner"),
        "owner_epoch": row.get::<i64, _>("owner_epoch"),
        "revision": row.get::<i64, _>("revision"),
        "next_fire_at": row.get::<OffsetDateTime, _>("next_fire_at").to_string(),
        "input_digest": row.get::<String, _>("input_digest"),
        "capability": row.get::<serde_json::Value, _>("payload")["capability"],
        "occurrence": occurrence.map(|item| serde_json::json!({
            "fire_at_utc": item.get::<OffsetDateTime, _>("fire_at_utc").to_string(),
            "task_id": item.get::<Option<String>, _>("task_id"),
            "outcome": item.get::<String, _>("outcome"),
        })),
        "task": task,
    })))
}

pub async fn tick(db: &Database) -> Result<usize> {
    state::reclaim_expired_leases(db).await?;
    expire_overdue(db).await?;
    retry_unsubmitted(db).await?;
    let mut fired = 0;
    for _ in 0..8 {
        if !fire_due_one(db).await? {
            break;
        }
        fired += 1;
    }
    Ok(fired)
}

async fn fire_due_one(db: &Database) -> Result<bool> {
    let mut tx = db.begin().await?;
    let row = sqlx::query(
        "SELECT tenant_id, schedule_id, subject_id, rule, timezone, version_semantics,
                revision, owner_epoch, next_fire_at, payload, input_digest
         FROM schedule
         WHERE enabled = TRUE AND cancelled = FALSE AND next_fire_at <= now()
         ORDER BY next_fire_at
         LIMIT 1
         FOR UPDATE SKIP LOCKED",
    )
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else {
        tx.commit().await?;
        return Ok(false);
    };
    let tenant_id: String = row.get("tenant_id");
    let schedule_id: String = row.get("schedule_id");
    let subject_id: String = row.get("subject_id");
    let fire_at: OffsetDateTime = row.get("next_fire_at");
    let revision: i64 = row.get("revision");
    let owner_epoch: i64 = row.get("owner_epoch");
    let payload: serde_json::Value = row.get("payload");
    let input_digest: String = row.get("input_digest");
    let semantics: String = row.get("version_semantics");
    let rule: String = row.get("rule");
    let timezone: String = row.get("timezone");
    let repeating = rule.starts_with("every:") || rule.starts_with("daily:");
    let overlap = if repeating {
        previous_task_active(&mut tx, &tenant_id, &schedule_id).await?
    } else {
        false
    };
    let outcome = if overlap { "skipped" } else { "fired" };
    let inserted = sqlx::query(
        "INSERT INTO occurrence (
            tenant_id, schedule_id, fire_at_utc, revision, owner_epoch, outcome
        ) VALUES ($1,$2,$3,$4,$5,$6)
        ON CONFLICT DO NOTHING",
    )
    .bind(&tenant_id)
    .bind(&schedule_id)
    .bind(fire_at)
    .bind(revision)
    .bind(owner_epoch)
    .bind(outcome)
    .execute(&mut *tx)
    .await?;
    if repeating {
        let next = next_fire_after(&rule, &timezone, fire_at)?;
        sqlx::query(
            "UPDATE schedule SET enabled = TRUE, next_fire_at = $1
             WHERE tenant_id = $2 AND schedule_id = $3 AND revision = $4",
        )
        .bind(next)
        .bind(&tenant_id)
        .bind(&schedule_id)
        .bind(revision)
        .execute(&mut *tx)
        .await?;
    } else {
        sqlx::query(
            "UPDATE schedule SET enabled = FALSE
             WHERE tenant_id = $1 AND schedule_id = $2 AND revision = $3",
        )
        .bind(&tenant_id)
        .bind(&schedule_id)
        .bind(revision)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    if inserted.rows_affected() == 0 || overlap {
        return Ok(true);
    }
    submit_occurrence(
        db,
        OccurrenceSubmit {
            tenant_id: &tenant_id,
            schedule_id: &schedule_id,
            subject_id: &subject_id,
            fire_at,
            payload: &payload,
            input_digest: &input_digest,
            semantics: &semantics,
        },
    )
    .await?;
    Ok(true)
}

async fn retry_unsubmitted(db: &Database) -> Result<()> {
    let rows = sqlx::query(
        "SELECT o.tenant_id, o.schedule_id, o.fire_at_utc, s.subject_id, s.payload,
                s.input_digest, s.version_semantics
         FROM occurrence o
         JOIN schedule s
           ON s.tenant_id = o.tenant_id AND s.schedule_id = o.schedule_id
         WHERE o.task_id IS NULL AND o.outcome <> 'skipped'
         ORDER BY o.fire_at_utc
         LIMIT 8",
    )
    .fetch_all(db.pool())
    .await?;
    for row in rows {
        let tenant_id: String = row.get("tenant_id");
        let schedule_id: String = row.get("schedule_id");
        let subject_id: String = row.get("subject_id");
        let payload: serde_json::Value = row.get("payload");
        let input_digest: String = row.get("input_digest");
        let semantics: String = row.get("version_semantics");
        submit_occurrence(
            db,
            OccurrenceSubmit {
                tenant_id: &tenant_id,
                schedule_id: &schedule_id,
                subject_id: &subject_id,
                fire_at: row.get("fire_at_utc"),
                payload: &payload,
                input_digest: &input_digest,
                semantics: &semantics,
            },
        )
        .await?;
    }
    Ok(())
}

struct OccurrenceSubmit<'a> {
    tenant_id: &'a str,
    schedule_id: &'a str,
    subject_id: &'a str,
    fire_at: OffsetDateTime,
    payload: &'a serde_json::Value,
    input_digest: &'a str,
    semantics: &'a str,
}

async fn submit_occurrence(db: &Database, item: OccurrenceSubmit<'_>) -> Result<()> {
    let identity = Identity {
        tenant_id: item.tenant_id.to_string(),
        subject_id: item.subject_id.to_string(),
        kind: "user".into(),
    };
    let request_key = format!("{}:{}", item.schedule_id, item.fire_at.unix_timestamp());
    let mut task_payload = item.payload.clone();
    task_payload["idempotency_key"] = serde_json::json!(request_key);
    task_payload["input_digest"] = serde_json::json!(item.input_digest);
    task_payload["schedule_id"] = serde_json::json!(item.schedule_id);
    task_payload["version_semantics"] = serde_json::json!(item.semantics);
    let submitted = state::submit_task(
        db,
        &identity,
        &request_key,
        &task_payload,
        item.input_digest,
    )
    .await?;
    let task_id = submitted["task_id"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let desktop_up = desktop_online(db, item.tenant_id).await?;
    let waiting = item.semantics == "latest_local" && !desktop_up;
    if waiting {
        sqlx::query("UPDATE task SET state = 'waiting' WHERE tenant_id = $1 AND task_id = $2")
            .bind(item.tenant_id)
            .bind(&task_id)
            .execute(db.pool())
            .await?;
        sqlx::query("UPDATE step SET state = 'waiting' WHERE tenant_id = $1 AND task_id = $2")
            .bind(item.tenant_id)
            .bind(&task_id)
            .execute(db.pool())
            .await?;
    }
    sqlx::query(
        "UPDATE occurrence SET task_id = $1, outcome = $2
         WHERE tenant_id = $3 AND schedule_id = $4 AND fire_at_utc = $5",
    )
    .bind(&task_id)
    .bind(if waiting { "waiting" } else { "fired" })
    .bind(item.tenant_id)
    .bind(item.schedule_id)
    .bind(item.fire_at)
    .execute(db.pool())
    .await?;
    Ok(())
}

async fn expire_overdue(db: &Database) -> Result<()> {
    sqlx::query(
        "UPDATE task t
         SET state = 'expired', state_version = state_version + 1
         FROM occurrence o
         JOIN schedule s
           ON s.tenant_id = o.tenant_id AND s.schedule_id = o.schedule_id
         WHERE t.tenant_id = o.tenant_id AND t.task_id = o.task_id
           AND t.state IN ('queued', 'waiting')
           AND s.version_semantics = 'latest_local'
           AND o.fire_at_utc + (s.grace_ms * interval '1 millisecond') < now()
           AND NOT EXISTS (
             SELECT 1 FROM executor e
             WHERE e.tenant_id = t.tenant_id
               AND e.environment IN ('desktop', 'banfei')
               AND e.revoked_at IS NULL AND e.draining = FALSE
               AND e.last_seen_at > now() - interval '45 seconds'
           )",
    )
    .execute(db.pool())
    .await?;
    sqlx::query(
        "UPDATE step SET state = 'expired'
         WHERE state IN ('queued', 'waiting')
           AND (tenant_id, task_id) IN (
             SELECT tenant_id, task_id FROM task WHERE state = 'expired'
           )",
    )
    .execute(db.pool())
    .await?;
    sqlx::query(
        "UPDATE occurrence SET outcome = 'expired'
         WHERE outcome IN ('fired', 'waiting')
           AND (tenant_id, task_id) IN (
             SELECT tenant_id, task_id FROM task WHERE state = 'expired'
           )",
    )
    .execute(db.pool())
    .await?;
    sqlx::query(
        "UPDATE task SET state = 'queued', state_version = state_version + 1
         WHERE state = 'waiting'
           AND payload->>'version_semantics' = 'latest_local'
           AND EXISTS (
             SELECT 1 FROM executor e
             WHERE e.tenant_id = task.tenant_id
               AND e.environment IN ('desktop', 'banfei')
               AND e.revoked_at IS NULL AND e.draining = FALSE
               AND e.last_seen_at > now() - interval '45 seconds'
           )",
    )
    .execute(db.pool())
    .await?;
    sqlx::query(
        "UPDATE step SET state = 'queued'
         WHERE state = 'waiting'
           AND (tenant_id, task_id) IN (
             SELECT tenant_id, task_id FROM task WHERE state = 'queued'
           )",
    )
    .execute(db.pool())
    .await?;
    sqlx::query(
        "UPDATE occurrence SET outcome = 'fired'
         WHERE outcome = 'waiting'
           AND (tenant_id, task_id) IN (
             SELECT tenant_id, task_id FROM task WHERE state IN ('queued', 'leased', 'succeeded')
           )",
    )
    .execute(db.pool())
    .await?;
    Ok(())
}

async fn desktop_online(db: &Database, tenant_id: &str) -> Result<bool> {
    let found: Option<String> = sqlx::query_scalar(
        "SELECT executor_id FROM executor
         WHERE tenant_id = $1 AND environment IN ('desktop', 'banfei')
           AND revoked_at IS NULL AND draining = FALSE
           AND last_seen_at > now() - interval '45 seconds'
         LIMIT 1",
    )
    .bind(tenant_id)
    .fetch_optional(db.pool())
    .await?;
    Ok(found.is_some())
}

async fn previous_task_active(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    tenant_id: &str,
    schedule_id: &str,
) -> Result<bool> {
    let state: Option<String> = sqlx::query_scalar(
        "SELECT t.state
         FROM occurrence o
         JOIN task t ON t.tenant_id = o.tenant_id AND t.task_id = o.task_id
         WHERE o.tenant_id = $1 AND o.schedule_id = $2 AND o.task_id IS NOT NULL
         ORDER BY o.fire_at_utc DESC
         LIMIT 1",
    )
    .bind(tenant_id)
    .bind(schedule_id)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(matches!(
        state.as_deref(),
        Some("queued" | "waiting" | "leased" | "running")
    ))
}

fn next_fire_at(rule: &str, timezone: &str, now: OffsetDateTime) -> Result<OffsetDateTime> {
    if let Some(stamp) = rule.strip_prefix("once:") {
        let fire = OffsetDateTime::parse(stamp, &Rfc3339)
            .map_err(|_| anyhow::anyhow!("once rule must be RFC3339"))?;
        return Ok(fire);
    }
    if let Some(seconds) = rule.strip_prefix("delay:") {
        return Ok(now + time::Duration::seconds(parse_seconds(seconds, "delay")?));
    }
    if rule.starts_with("every:") || rule.starts_with("daily:") {
        return next_fire_after(rule, timezone, now);
    }
    bail!("rule must be once:<rfc3339>, delay:<seconds>, every:<seconds>, or daily:HH:MM")
}

fn next_fire_after(rule: &str, timezone: &str, after: OffsetDateTime) -> Result<OffsetDateTime> {
    if let Some(seconds) = rule.strip_prefix("every:") {
        return Ok(after + time::Duration::seconds(parse_seconds(seconds, "every")?));
    }
    if let Some(clock) = rule.strip_prefix("daily:") {
        return next_daily(timezone, clock, after);
    }
    bail!("repeating rule must be every:<seconds> or daily:HH:MM")
}

fn parse_seconds(raw: &str, kind: &str) -> Result<i64> {
    let seconds: i64 = raw
        .parse()
        .map_err(|_| anyhow::anyhow!("{kind} rule must be {kind}:<seconds>"))?;
    if !(1..=86400).contains(&seconds) {
        bail!("{kind} seconds must be 1..=86400");
    }
    Ok(seconds)
}

fn next_daily(timezone: &str, clock: &str, after: OffsetDateTime) -> Result<OffsetDateTime> {
    let Some((hour, minute)) = clock.split_once(':') else {
        bail!("daily rule must be daily:HH:MM");
    };
    let hour: u8 = hour
        .parse()
        .map_err(|_| anyhow::anyhow!("daily hour must be 00-23"))?;
    let minute: u8 = minute
        .parse()
        .map_err(|_| anyhow::anyhow!("daily minute must be 00-59"))?;
    let zone = time_tz::timezones::get_by_name(timezone)
        .ok_or_else(|| anyhow::anyhow!("unknown timezone"))?;
    let local = after.to_timezone(zone);
    let clock_time = time::Time::from_hms(hour, minute, 0)
        .map_err(|_| anyhow::anyhow!("daily rule must be daily:HH:MM"))?;
    let mut date = local.date();
    loop {
        let candidate = date.with_time(clock_time).assume_timezone(zone);
        let fire = match candidate {
            time_tz::OffsetResult::Some(value) => value,
            time_tz::OffsetResult::Ambiguous(earliest, _) => earliest,
            time_tz::OffsetResult::None => {
                date = date
                    .next_day()
                    .ok_or_else(|| anyhow::anyhow!("daily date overflow"))?;
                continue;
            }
        };
        if fire > after {
            return Ok(fire.to_offset(time::UtcOffset::UTC));
        }
        date = date
            .next_day()
            .ok_or_else(|| anyhow::anyhow!("daily date overflow"))?;
    }
}

fn required_revision(request: &serde_json::Value) -> Result<i64> {
    request
        .get("revision")
        .and_then(|value| value.as_i64())
        .filter(|value| *value >= 1)
        .ok_or_else(|| anyhow::anyhow!("revision required"))
}

struct SchedulePatch<'a> {
    revision: i64,
    enabled: Option<bool>,
    cancelled: Option<bool>,
    rule: Option<&'a str>,
    timezone: Option<&'a str>,
}

async fn bump_schedule(
    db: &Database,
    identity: &Identity,
    schedule_id: &str,
    patch: SchedulePatch<'_>,
) -> Result<serde_json::Value> {
    let SchedulePatch {
        revision,
        enabled,
        cancelled,
        rule,
        timezone,
    } = patch;
    let current = get_schedule(db, identity, schedule_id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("schedule not found"))?;
    if current["cancelled"].as_bool() == Some(true) && cancelled != Some(true) {
        bail!("conflict: cancelled schedule cannot change");
    }
    if current["revision"].as_i64() != Some(revision) {
        bail!("conflict: revision mismatch");
    }
    if current["handoff_id"].as_str().is_some() && enabled == Some(true) && cancelled != Some(true)
    {
        let prepared: Option<String> = sqlx::query_scalar(
            "SELECT handoff_id FROM handoff
             WHERE tenant_id = $1 AND schedule_id = $2 AND state = 'prepared'",
        )
        .bind(&identity.tenant_id)
        .bind(schedule_id)
        .fetch_optional(db.pool())
        .await?;
        if prepared.is_some() {
            bail!("conflict: prepared handoff keeps the schedule paused");
        }
    }
    let next_rule = rule.unwrap_or(current["rule"].as_str().unwrap_or(""));
    let next_timezone = timezone.unwrap_or(current["timezone"].as_str().unwrap_or("UTC"));
    if rule.is_some() || timezone.is_some() {
        let parsed = roamshift_protocol::messages::ScheduleRequest {
            protocol: "v1".into(),
            timezone: next_timezone.to_string(),
            rule: next_rule.to_string(),
            version_semantics: roamshift_protocol::messages::VersionSemantics::ApprovedSnapshot,
            grace_ms: 60_000,
            enabled: true,
        };
        validate_schedule(&parsed).map_err(|err| anyhow::anyhow!(err.public_reason))?;
    }
    let stored_next: OffsetDateTime = sqlx::query_scalar(
        "SELECT next_fire_at FROM schedule
         WHERE tenant_id = $1 AND subject_id = $2 AND schedule_id = $3",
    )
    .bind(&identity.tenant_id)
    .bind(&identity.subject_id)
    .bind(schedule_id)
    .fetch_one(db.pool())
    .await?;
    let now = db.now().await?;
    let next_fire = if rule.is_some() || timezone.is_some() {
        next_fire_at(next_rule, next_timezone, now)?
    } else {
        stored_next
    };
    let next_enabled = enabled.unwrap_or(current["enabled"].as_bool().unwrap_or(false));
    let next_cancelled = cancelled.unwrap_or(current["cancelled"].as_bool().unwrap_or(false));
    let updated = sqlx::query(
        "UPDATE schedule
         SET enabled = $1, cancelled = $2, rule = $3, timezone = $4,
             next_fire_at = $5, revision = revision + 1
         WHERE tenant_id = $6 AND subject_id = $7 AND schedule_id = $8 AND revision = $9",
    )
    .bind(next_enabled && !next_cancelled)
    .bind(next_cancelled)
    .bind(next_rule)
    .bind(next_timezone)
    .bind(next_fire)
    .bind(&identity.tenant_id)
    .bind(&identity.subject_id)
    .bind(schedule_id)
    .bind(revision)
    .execute(db.pool())
    .await?;
    if updated.rows_affected() != 1 {
        bail!("conflict: revision mismatch");
    }
    get_schedule(db, identity, schedule_id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("schedule missing after update"))
}

pub async fn pause_schedule(
    db: &Database,
    identity: &Identity,
    schedule_id: &str,
    request: &serde_json::Value,
) -> Result<serde_json::Value> {
    bump_schedule(
        db,
        identity,
        schedule_id,
        SchedulePatch {
            revision: required_revision(request)?,
            enabled: Some(false),
            cancelled: None,
            rule: None,
            timezone: None,
        },
    )
    .await
}

pub async fn resume_schedule(
    db: &Database,
    identity: &Identity,
    schedule_id: &str,
    request: &serde_json::Value,
) -> Result<serde_json::Value> {
    bump_schedule(
        db,
        identity,
        schedule_id,
        SchedulePatch {
            revision: required_revision(request)?,
            enabled: Some(true),
            cancelled: None,
            rule: None,
            timezone: None,
        },
    )
    .await
}

pub async fn cancel_schedule(
    db: &Database,
    identity: &Identity,
    schedule_id: &str,
    request: &serde_json::Value,
) -> Result<serde_json::Value> {
    bump_schedule(
        db,
        identity,
        schedule_id,
        SchedulePatch {
            revision: required_revision(request)?,
            enabled: Some(false),
            cancelled: Some(true),
            rule: None,
            timezone: None,
        },
    )
    .await
}

pub async fn edit_schedule(
    db: &Database,
    identity: &Identity,
    schedule_id: &str,
    request: &serde_json::Value,
) -> Result<serde_json::Value> {
    let enabled = request.get("enabled").and_then(|value| value.as_bool());
    bump_schedule(
        db,
        identity,
        schedule_id,
        SchedulePatch {
            revision: required_revision(request)?,
            enabled,
            cancelled: None,
            rule: request.get("rule").and_then(|value| value.as_str()),
            timezone: request.get("timezone").and_then(|value| value.as_str()),
        },
    )
    .await
}

pub async fn prepare_handoff(
    db: &Database,
    identity: &Identity,
    request: &serde_json::Value,
) -> Result<serde_json::Value> {
    let parsed: roamshift_protocol::messages::HandoffRequest =
        serde_json::from_value(serde_json::json!({
            "protocol": request.get("protocol").cloned().unwrap_or(serde_json::json!("v1")),
            "schedule_id": request.get("schedule_id").cloned().unwrap_or(serde_json::json!("")),
            "target_owner": request.get("target_owner").cloned().unwrap_or(serde_json::json!("")),
            "cutover_at": request.get("cutover_at").cloned().unwrap_or(serde_json::json!("")),
            "owner_epoch": request.get("owner_epoch").cloned().unwrap_or(serde_json::json!(0)),
            "revision": request.get("revision").cloned().unwrap_or(serde_json::json!(0)),
        }))
        .map_err(|err| anyhow::anyhow!(err.to_string()))?;
    roamshift_protocol::validate::validate_handoff(&parsed)
        .map_err(|err| anyhow::anyhow!(err.public_reason))?;
    let handoff_id = request
        .get("handoff_id")
        .and_then(|value| value.as_str())
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("ho-{}", Uuid::new_v4().simple()));
    if let Some(existing) = get_handoff(db, identity, &handoff_id).await? {
        return Ok(existing);
    }
    let schedule_id = parsed.schedule_id.as_str();
    let current = get_schedule(db, identity, schedule_id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("schedule not found"))?;
    if current["cancelled"].as_bool() == Some(true) {
        bail!("conflict: cancelled schedule cannot hand off");
    }
    if current["owner_epoch"].as_u64() != Some(parsed.owner_epoch)
        || current["revision"].as_u64() != Some(parsed.revision)
    {
        bail!("conflict: revision mismatch");
    }
    let cutover = OffsetDateTime::parse(&parsed.cutover_at, &Rfc3339)
        .map_err(|_| anyhow::anyhow!("cutover_at must be RFC3339"))?;
    let mut tx = db.begin().await?;
    sqlx::query(
        "INSERT INTO handoff (
            tenant_id, handoff_id, schedule_id, subject_id, source_owner, target_owner,
            cutover_at, owner_epoch, revision, state
        ) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,'prepared')",
    )
    .bind(&identity.tenant_id)
    .bind(&handoff_id)
    .bind(schedule_id)
    .bind(&identity.subject_id)
    .bind(current["owner"].as_str().unwrap_or("cloud"))
    .bind(&parsed.target_owner)
    .bind(cutover)
    .bind(parsed.owner_epoch as i64)
    .bind(parsed.revision as i64)
    .execute(&mut *tx)
    .await?;
    let updated = sqlx::query(
        "UPDATE schedule
         SET enabled = FALSE, handoff_id = $1, revision = revision + 1
         WHERE tenant_id = $2 AND subject_id = $3 AND schedule_id = $4 AND revision = $5",
    )
    .bind(&handoff_id)
    .bind(&identity.tenant_id)
    .bind(&identity.subject_id)
    .bind(schedule_id)
    .bind(parsed.revision as i64)
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() != 1 {
        bail!("conflict: revision mismatch");
    }
    tx.commit().await?;
    get_handoff(db, identity, &handoff_id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("handoff missing after insert"))
}

pub async fn get_handoff(
    db: &Database,
    identity: &Identity,
    handoff_id: &str,
) -> Result<Option<serde_json::Value>> {
    let row = sqlx::query(
        "SELECT handoff_id, schedule_id, source_owner, target_owner, cutover_at,
                owner_epoch, revision, state
         FROM handoff
         WHERE tenant_id = $1 AND subject_id = $2 AND handoff_id = $3",
    )
    .bind(&identity.tenant_id)
    .bind(&identity.subject_id)
    .bind(handoff_id)
    .fetch_optional(db.pool())
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let schedule_id: String = row.get("schedule_id");
    let schedule = get_schedule(db, identity, &schedule_id).await?;
    Ok(Some(serde_json::json!({
        "handoff_id": row.get::<String, _>("handoff_id"),
        "schedule_id": schedule_id,
        "source_owner": row.get::<String, _>("source_owner"),
        "target_owner": row.get::<String, _>("target_owner"),
        "cutover_at": row.get::<OffsetDateTime, _>("cutover_at").to_string(),
        "owner_epoch": row.get::<i64, _>("owner_epoch"),
        "revision": row.get::<i64, _>("revision"),
        "state": row.get::<String, _>("state"),
        "schedule": schedule,
    })))
}

pub async fn commit_handoff(
    db: &Database,
    identity: &Identity,
    handoff_id: &str,
) -> Result<serde_json::Value> {
    finish_handoff(db, identity, handoff_id, "committed").await
}

pub async fn abort_handoff(
    db: &Database,
    identity: &Identity,
    handoff_id: &str,
) -> Result<serde_json::Value> {
    finish_handoff(db, identity, handoff_id, "aborted").await
}

async fn finish_handoff(
    db: &Database,
    identity: &Identity,
    handoff_id: &str,
    next_state: &str,
) -> Result<serde_json::Value> {
    let current = get_handoff(db, identity, handoff_id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("handoff not found"))?;
    if current["state"].as_str() != Some("prepared") {
        bail!("conflict: handoff is already {}", current["state"]);
    }
    let schedule_id = current["schedule_id"].as_str().unwrap_or("");
    let mut tx = db.begin().await?;
    let updated = sqlx::query(
        "UPDATE handoff SET state = $1
         WHERE tenant_id = $2 AND handoff_id = $3 AND state = 'prepared'",
    )
    .bind(next_state)
    .bind(&identity.tenant_id)
    .bind(handoff_id)
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() != 1 {
        bail!("conflict: handoff is no longer prepared");
    }
    if next_state == "committed" {
        sqlx::query(
            "UPDATE schedule
             SET owner = $1, owner_epoch = owner_epoch + 1, enabled = TRUE,
                 handoff_id = $2, revision = revision + 1
             WHERE tenant_id = $3 AND subject_id = $4 AND schedule_id = $5 AND cancelled = FALSE",
        )
        .bind(current["target_owner"].as_str().unwrap_or("desktop"))
        .bind(handoff_id)
        .bind(&identity.tenant_id)
        .bind(&identity.subject_id)
        .bind(schedule_id)
        .execute(&mut *tx)
        .await?;
    } else {
        sqlx::query(
            "UPDATE schedule
             SET enabled = TRUE, handoff_id = NULL, revision = revision + 1
             WHERE tenant_id = $1 AND subject_id = $2 AND schedule_id = $3 AND cancelled = FALSE",
        )
        .bind(&identity.tenant_id)
        .bind(&identity.subject_id)
        .bind(schedule_id)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    get_handoff(db, identity, handoff_id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("handoff missing after update"))
}
