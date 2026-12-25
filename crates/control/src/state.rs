use crate::auth::Identity;
use crate::db::Database;
use anyhow::{Result, bail};
use sha2::{Digest, Sha256};
use sqlx::Row;
use uuid::Uuid;

pub fn payload_digest(value: &serde_json::Value) -> String {
    hex::encode(Sha256::digest(value.to_string().as_bytes()))
}

pub async fn submit_task(
    db: &Database,
    identity: &Identity,
    request_key: &str,
    payload: &serde_json::Value,
    input_digest: &str,
) -> Result<serde_json::Value> {
    let digest = payload_digest(payload);
    if let Some(existing) = sqlx::query(
        "SELECT task_id, payload_digest, state, state_version FROM task
         WHERE tenant_id = $1 AND subject_id = $2 AND request_key = $3",
    )
    .bind(&identity.tenant_id)
    .bind(&identity.subject_id)
    .bind(request_key)
    .fetch_optional(db.pool())
    .await?
    {
        let stored: String = existing.get("payload_digest");
        if stored != digest {
            bail!("idempotency conflict");
        }
        return Ok(serde_json::json!({
            "task_id": existing.get::<String, _>("task_id"),
            "state": existing.get::<String, _>("state"),
            "state_version": existing.get::<i64, _>("state_version"),
            "reused": true
        }));
    }

    let task_id = format!("task-{}", Uuid::new_v4().simple());
    let step_id = format!("step-{}", Uuid::new_v4().simple());
    let mut tx = db.begin().await?;
    let capability = payload
        .get("capability")
        .and_then(|value| value.as_str())
        .unwrap_or("file.measure@1");
    sqlx::query(
        "INSERT INTO task (tenant_id, task_id, subject_id, request_key, payload_digest, payload, state)
         VALUES ($1,$2,$3,$4,$5,$6,'queued')",
    )
    .bind(&identity.tenant_id)
    .bind(&task_id)
    .bind(&identity.subject_id)
    .bind(request_key)
    .bind(&digest)
    .bind(payload)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO step (tenant_id, step_id, task_id, capability_version, state, input_digest)
         VALUES ($1,$2,$3,$4,'queued',$5)",
    )
    .bind(&identity.tenant_id)
    .bind(&step_id)
    .bind(&task_id)
    .bind(capability)
    .bind(input_digest)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO task_event (tenant_id, task_id, seq, event_type, state_version)
         VALUES ($1,$2,1,'accepted',1)",
    )
    .bind(&identity.tenant_id)
    .bind(&task_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(serde_json::json!({
        "task_id": task_id,
        "step_id": step_id,
        "state": "queued",
        "state_version": 1,
        "reused": false
    }))
}

async fn append_event(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    tenant_id: &str,
    task_id: &str,
    event_type: &str,
) -> Result<()> {
    let seq: i64 = sqlx::query_scalar(
        "SELECT COALESCE(MAX(seq), 0) + 1 FROM task_event WHERE tenant_id = $1 AND task_id = $2",
    )
    .bind(tenant_id)
    .bind(task_id)
    .fetch_one(&mut **tx)
    .await?;
    let state_version: i64 =
        sqlx::query_scalar("SELECT state_version FROM task WHERE tenant_id = $1 AND task_id = $2")
            .bind(tenant_id)
            .bind(task_id)
            .fetch_one(&mut **tx)
            .await?;
    sqlx::query(
        "INSERT INTO task_event (tenant_id, task_id, seq, event_type, state_version)
         VALUES ($1,$2,$3,$4,$5)",
    )
    .bind(tenant_id)
    .bind(task_id)
    .bind(seq)
    .bind(event_type)
    .bind(state_version)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// 租约到期后把步骤退回队列。旧尝试记为 expired，迟到的完成不能覆盖新结果。
pub async fn reclaim_expired_leases(db: &Database) -> Result<u64> {
    let mut tx = db.begin().await?;
    let rows = sqlx::query(
        "SELECT tenant_id, attempt_id, step_id
         FROM attempt
         WHERE status IN ('leased', 'running') AND lease_until <= now()
         FOR UPDATE",
    )
    .fetch_all(&mut *tx)
    .await?;
    for row in &rows {
        let tenant_id: String = row.get("tenant_id");
        let attempt_id: String = row.get("attempt_id");
        let step_id: String = row.get("step_id");
        reclaim_attempt(&mut tx, &tenant_id, &attempt_id, &step_id).await?;
    }
    let expired = rows.len() as u64;
    tx.commit().await?;
    Ok(expired)
}

async fn reclaim_attempt(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    tenant_id: &str,
    attempt_id: &str,
    step_id: &str,
) -> Result<()> {
    sqlx::query(
        "UPDATE attempt SET status = 'expired'
         WHERE tenant_id = $1 AND attempt_id = $2 AND status IN ('leased', 'running')",
    )
    .bind(tenant_id)
    .bind(attempt_id)
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "UPDATE step SET state = 'queued'
         WHERE tenant_id = $1 AND step_id = $2 AND state IN ('leased', 'running')",
    )
    .bind(tenant_id)
    .bind(step_id)
    .execute(&mut **tx)
    .await?;
    let updated = sqlx::query(
        "UPDATE task SET state = 'queued', state_version = state_version + 1
         WHERE tenant_id = $1
           AND task_id = (SELECT task_id FROM step WHERE tenant_id = $1 AND step_id = $2)
           AND state IN ('leased', 'running')",
    )
    .bind(tenant_id)
    .bind(step_id)
    .execute(&mut **tx)
    .await?;
    if updated.rows_affected() > 0 {
        let task_id: String =
            sqlx::query_scalar("SELECT task_id FROM step WHERE tenant_id = $1 AND step_id = $2")
                .bind(tenant_id)
                .bind(step_id)
                .fetch_one(&mut **tx)
                .await?;
        append_event(tx, tenant_id, &task_id, "requeued").await?;
    }
    Ok(())
}

pub async fn claim(
    db: &Database,
    identity: &Identity,
    executor_id: &str,
    session_epoch: i64,
) -> Result<Option<serde_json::Value>> {
    reclaim_expired_leases(db).await?;
    let mut tx = db.begin().await?;
    let executor = sqlx::query(
        "SELECT executor_id, environment FROM executor
         WHERE tenant_id = $1 AND executor_id = $2 AND subject_id = $3
           AND session_epoch = $4 AND draining = FALSE AND revoked_at IS NULL
           AND last_seen_at > now() - interval '45 seconds'
         FOR UPDATE",
    )
    .bind(&identity.tenant_id)
    .bind(executor_id)
    .bind(&identity.subject_id)
    .bind(session_epoch)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(executor) = executor else {
        bail!("executor cannot claim");
    };
    let environment: String = executor.get("environment");
    let local_executor = environment == "desktop" || environment == "banfei";
    let step = sqlx::query(
        "SELECT s.step_id, s.task_id, s.input_digest, s.capability_version, t.payload
         FROM step s
         JOIN task t ON t.tenant_id = s.tenant_id AND t.task_id = s.task_id
         WHERE s.tenant_id = $1 AND s.state = 'queued'
           AND s.capability_version IN (
             SELECT r.capability_id || '@' || r.version
             FROM executor_binding b
             JOIN capability_release r
               ON r.tenant_id = b.tenant_id AND r.release_id = b.release_id
             WHERE b.tenant_id = $1 AND b.executor_id = $2
           )
           AND (
             COALESCE(t.payload->>'version_semantics', 'approved_snapshot') <> 'latest_local'
             OR $3
           )
         ORDER BY s.step_id LIMIT 1 FOR UPDATE OF s",
    )
    .bind(&identity.tenant_id)
    .bind(executor_id)
    .bind(local_executor)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(step) = step else {
        tx.commit().await?;
        return Ok(None);
    };
    let attempt_id = format!("att-{}", Uuid::new_v4().simple());
    let step_id: String = step.get("step_id");
    let task_id: String = step.get("task_id");
    let payload: serde_json::Value = step.get("payload");
    sqlx::query(
        "INSERT INTO attempt (
            tenant_id, attempt_id, step_id, executor_id, session_epoch, lease_epoch, lease_until, status
        ) VALUES ($1,$2,$3,$4,$5,1, now() + interval '90 seconds', 'leased')",
    )
    .bind(&identity.tenant_id)
    .bind(&attempt_id)
    .bind(&step_id)
    .bind(executor_id)
    .bind(session_epoch)
    .execute(&mut *tx)
    .await?;
    sqlx::query("UPDATE step SET state = 'leased' WHERE tenant_id = $1 AND step_id = $2")
        .bind(&identity.tenant_id)
        .bind(&step_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE task SET state = 'leased', state_version = state_version + 1 WHERE tenant_id = $1 AND task_id = $2")
        .bind(&identity.tenant_id)
        .bind(&task_id)
    .execute(&mut *tx)
    .await?;
    append_event(&mut tx, &identity.tenant_id, &task_id, "leased").await?;
    let lease_until: String = sqlx::query_scalar(
        "SELECT lease_until::text FROM attempt WHERE tenant_id = $1 AND attempt_id = $2",
    )
    .bind(&identity.tenant_id)
    .bind(&attempt_id)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Some(serde_json::json!({
        "task_id": task_id,
        "step_id": step_id,
        "attempt_id": attempt_id,
        "executor_id": executor_id,
        "session_epoch": session_epoch,
        "lease_epoch": 1,
        "lease_until": lease_until,
        "capability_version": step.get::<String, _>("capability_version"),
        "input_digest": step.get::<String, _>("input_digest"),
        "payload": payload,
    })))
}

pub struct CompleteReport<'a> {
    pub attempt_id: &'a str,
    pub session_epoch: i64,
    pub lease_epoch: i64,
    pub artifact_digest: &'a str,
    pub lines: i64,
    pub bytes: i64,
    pub answer: Option<&'a str>,
}

pub async fn complete(
    db: &Database,
    identity: &Identity,
    report: CompleteReport<'_>,
) -> Result<serde_json::Value> {
    let CompleteReport {
        attempt_id,
        session_epoch,
        lease_epoch,
        artifact_digest,
        lines,
        bytes,
        answer,
    } = report;
    let mut tx = db.begin().await?;
    let attempt = sqlx::query(
        "SELECT step_id, executor_id, status, lease_until <= now() AS expired FROM attempt
         WHERE tenant_id = $1 AND attempt_id = $2 AND session_epoch = $3 AND lease_epoch = $4
         FOR UPDATE",
    )
    .bind(&identity.tenant_id)
    .bind(attempt_id)
    .bind(session_epoch)
    .bind(lease_epoch)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(attempt) = attempt else {
        bail!("attempt is not current");
    };
    let status: String = attempt.get("status");
    if status == "succeeded" {
        tx.commit().await?;
        return Ok(
            serde_json::json!({"attempt_id": attempt_id, "status": "succeeded", "duplicate": true}),
        );
    }
    if status != "leased" && status != "running" {
        bail!("late result cannot overwrite");
    }
    let step_id: String = attempt.get("step_id");
    if attempt.get::<bool, _>("expired") {
        reclaim_attempt(&mut tx, &identity.tenant_id, attempt_id, &step_id).await?;
        tx.commit().await?;
        bail!("lease expired");
    }
    sqlx::query(
        "UPDATE attempt SET status = 'succeeded', artifact_digest = $1, lines = $2, bytes = $3, answer = $4
         WHERE tenant_id = $5 AND attempt_id = $6",
    )
    .bind(artifact_digest)
    .bind(lines)
    .bind(bytes)
    .bind(answer)
    .bind(&identity.tenant_id)
    .bind(attempt_id)
    .execute(&mut *tx)
    .await?;
    sqlx::query("UPDATE step SET state = 'succeeded' WHERE tenant_id = $1 AND step_id = $2")
        .bind(&identity.tenant_id)
        .bind(&step_id)
        .execute(&mut *tx)
        .await?;
    let task_id: String =
        sqlx::query_scalar("SELECT task_id FROM step WHERE tenant_id = $1 AND step_id = $2")
            .bind(&identity.tenant_id)
            .bind(&step_id)
            .fetch_one(&mut *tx)
            .await?;
    sqlx::query(
        "UPDATE task SET state = 'succeeded', state_version = state_version + 1
         WHERE tenant_id = $1 AND task_id = $2",
    )
    .bind(&identity.tenant_id)
    .bind(&task_id)
    .execute(&mut *tx)
    .await?;
    append_event(&mut tx, &identity.tenant_id, &task_id, "succeeded").await?;
    tx.commit().await?;
    Ok(serde_json::json!({
        "task_id": task_id,
        "attempt_id": attempt_id,
        "status": "succeeded",
        "lines": lines,
        "bytes": bytes,
        "artifact_digest": artifact_digest
    }))
}

pub async fn get_task_by_key(
    db: &Database,
    identity: &Identity,
    request_key: &str,
) -> Result<Option<serde_json::Value>> {
    let task_id: Option<String> = sqlx::query_scalar(
        "SELECT task_id FROM task
         WHERE tenant_id = $1 AND subject_id = $2 AND request_key = $3",
    )
    .bind(&identity.tenant_id)
    .bind(&identity.subject_id)
    .bind(request_key)
    .fetch_optional(db.pool())
    .await?;
    match task_id {
        Some(task_id) => get_task(db, identity, &task_id).await,
        None => Ok(None),
    }
}

pub async fn cancel_task(
    db: &Database,
    identity: &Identity,
    task_id: &str,
    expected_version: Option<i64>,
) -> Result<serde_json::Value> {
    let mut tx = db.begin().await?;
    let task = sqlx::query(
        "SELECT state, state_version FROM task
         WHERE tenant_id = $1 AND subject_id = $2 AND task_id = $3
         FOR UPDATE",
    )
    .bind(&identity.tenant_id)
    .bind(&identity.subject_id)
    .bind(task_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(task) = task else {
        bail!("task not found");
    };
    let state: String = task.get("state");
    let version: i64 = task.get("state_version");
    if let Some(expected) = expected_version
        && expected != version
    {
        bail!("conflict: state version mismatch");
    }
    if matches!(
        state.as_str(),
        "succeeded" | "failed" | "expired" | "cancelled"
    ) {
        bail!("conflict: task is already {state}");
    }
    let next = if matches!(state.as_str(), "queued" | "waiting" | "accepted") {
        "cancelled"
    } else {
        "cancel_requested"
    };
    sqlx::query(
        "UPDATE task SET state = $1, state_version = state_version + 1
         WHERE tenant_id = $2 AND task_id = $3",
    )
    .bind(next)
    .bind(&identity.tenant_id)
    .bind(task_id)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "UPDATE step SET state = $1
         WHERE tenant_id = $2 AND task_id = $3 AND state IN ('queued', 'waiting', 'leased', 'running')",
    )
    .bind(if next == "cancelled" { "cancelled" } else { "cancel_requested" })
    .bind(&identity.tenant_id)
    .bind(task_id)
    .execute(&mut *tx)
    .await?;
    if next == "cancelled" {
        sqlx::query(
            "UPDATE attempt SET status = 'cancelled'
             WHERE tenant_id = $1 AND status IN ('leased', 'running')
               AND step_id IN (SELECT step_id FROM step WHERE tenant_id = $1 AND task_id = $2)",
        )
        .bind(&identity.tenant_id)
        .bind(task_id)
        .execute(&mut *tx)
        .await?;
    }
    append_event(&mut tx, &identity.tenant_id, task_id, next).await?;
    tx.commit().await?;
    get_task(db, identity, task_id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("task missing after cancel"))
}

async fn load_attempt(
    db: &Database,
    identity: &Identity,
    attempt_id: &str,
) -> Result<Option<serde_json::Value>> {
    let row = sqlx::query(
        "SELECT a.attempt_id, a.step_id, a.executor_id, a.session_epoch, a.lease_epoch,
                a.lease_until::text AS lease_until, a.status, s.task_id
         FROM attempt a
         JOIN step s ON s.tenant_id = a.tenant_id AND s.step_id = a.step_id
         JOIN task t ON t.tenant_id = s.tenant_id AND t.task_id = s.task_id
         WHERE a.tenant_id = $1 AND a.attempt_id = $2 AND t.subject_id = $3",
    )
    .bind(&identity.tenant_id)
    .bind(attempt_id)
    .bind(&identity.subject_id)
    .fetch_optional(db.pool())
    .await?;
    Ok(row.map(|row| {
        serde_json::json!({
            "attempt_id": row.get::<String, _>("attempt_id"),
            "task_id": row.get::<String, _>("task_id"),
            "step_id": row.get::<String, _>("step_id"),
            "executor_id": row.get::<String, _>("executor_id"),
            "session_epoch": row.get::<i64, _>("session_epoch"),
            "lease_epoch": row.get::<i64, _>("lease_epoch"),
            "lease_until": row.get::<String, _>("lease_until"),
            "status": row.get::<String, _>("status"),
        })
    }))
}

pub async fn get_attempt(
    db: &Database,
    identity: &Identity,
    attempt_id: &str,
) -> Result<Option<serde_json::Value>> {
    load_attempt(db, identity, attempt_id).await
}

pub async fn ack_attempt(
    db: &Database,
    identity: &Identity,
    attempt_id: &str,
    session_epoch: i64,
    lease_epoch: i64,
) -> Result<serde_json::Value> {
    renew_or_ack(db, identity, attempt_id, session_epoch, lease_epoch, true).await
}

pub async fn renew_attempt(
    db: &Database,
    identity: &Identity,
    attempt_id: &str,
    session_epoch: i64,
    lease_epoch: i64,
) -> Result<serde_json::Value> {
    renew_or_ack(db, identity, attempt_id, session_epoch, lease_epoch, false).await
}

/// 执行失败时立刻交回租约。任务回到队列，迟到的完成不能覆盖后来的尝试。
pub async fn fail_attempt(
    db: &Database,
    identity: &Identity,
    attempt_id: &str,
    session_epoch: i64,
    lease_epoch: i64,
) -> Result<serde_json::Value> {
    let mut tx = db.begin().await?;
    let attempt = sqlx::query(
        "SELECT step_id, status, lease_until <= now() AS expired FROM attempt
         WHERE tenant_id = $1 AND attempt_id = $2 AND session_epoch = $3 AND lease_epoch = $4
         FOR UPDATE",
    )
    .bind(&identity.tenant_id)
    .bind(attempt_id)
    .bind(session_epoch)
    .bind(lease_epoch)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(attempt) = attempt else {
        bail!("attempt is not current");
    };
    let status: String = attempt.get("status");
    if status != "leased" && status != "running" {
        bail!("late result cannot overwrite");
    }
    let step_id: String = attempt.get("step_id");
    if attempt.get::<bool, _>("expired") {
        reclaim_attempt(&mut tx, &identity.tenant_id, attempt_id, &step_id).await?;
        tx.commit().await?;
        bail!("lease expired");
    }
    sqlx::query(
        "UPDATE attempt SET status = 'failed'
         WHERE tenant_id = $1 AND attempt_id = $2",
    )
    .bind(&identity.tenant_id)
    .bind(attempt_id)
    .execute(&mut *tx)
    .await?;
    let task = sqlx::query(
        "SELECT t.task_id, t.state
         FROM step s
         JOIN task t ON t.tenant_id = s.tenant_id AND t.task_id = s.task_id
         WHERE s.tenant_id = $1 AND s.step_id = $2
         FOR UPDATE OF t",
    )
    .bind(&identity.tenant_id)
    .bind(&step_id)
    .fetch_one(&mut *tx)
    .await?;
    let task_id: String = task.get("task_id");
    let task_state: String = task.get("state");
    let failed_attempts: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM attempt
         WHERE tenant_id = $1 AND step_id = $2 AND status = 'failed'",
    )
    .bind(&identity.tenant_id)
    .bind(&step_id)
    .fetch_one(&mut *tx)
    .await?;
    let next_task_state = if task_state == "cancel_requested" {
        sqlx::query("UPDATE step SET state = 'cancelled' WHERE tenant_id = $1 AND step_id = $2")
            .bind(&identity.tenant_id)
            .bind(&step_id)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "UPDATE task SET state = 'cancelled', state_version = state_version + 1
             WHERE tenant_id = $1 AND task_id = $2",
        )
        .bind(&identity.tenant_id)
        .bind(&task_id)
        .execute(&mut *tx)
        .await?;
        append_event(&mut tx, &identity.tenant_id, &task_id, "cancelled").await?;
        "cancelled"
    } else if failed_attempts >= 3 {
        sqlx::query("UPDATE step SET state = 'failed' WHERE tenant_id = $1 AND step_id = $2")
            .bind(&identity.tenant_id)
            .bind(&step_id)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "UPDATE task SET state = 'failed', state_version = state_version + 1
             WHERE tenant_id = $1 AND task_id = $2",
        )
        .bind(&identity.tenant_id)
        .bind(&task_id)
        .execute(&mut *tx)
        .await?;
        append_event(&mut tx, &identity.tenant_id, &task_id, "attempt_failed").await?;
        append_event(&mut tx, &identity.tenant_id, &task_id, "failed").await?;
        "failed"
    } else {
        sqlx::query(
            "UPDATE step SET state = 'queued'
             WHERE tenant_id = $1 AND step_id = $2 AND state IN ('leased', 'running')",
        )
        .bind(&identity.tenant_id)
        .bind(&step_id)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "UPDATE task SET state = 'queued', state_version = state_version + 1
             WHERE tenant_id = $1 AND task_id = $2 AND state IN ('leased', 'running')",
        )
        .bind(&identity.tenant_id)
        .bind(&task_id)
        .execute(&mut *tx)
        .await?;
        append_event(&mut tx, &identity.tenant_id, &task_id, "attempt_failed").await?;
        append_event(&mut tx, &identity.tenant_id, &task_id, "requeued").await?;
        "queued"
    };
    tx.commit().await?;
    Ok(serde_json::json!({
        "attempt_id": attempt_id,
        "task_id": task_id,
        "status": "failed",
        "task_state": next_task_state,
    }))
}

async fn renew_or_ack(
    db: &Database,
    identity: &Identity,
    attempt_id: &str,
    session_epoch: i64,
    lease_epoch: i64,
    ack: bool,
) -> Result<serde_json::Value> {
    let mut tx = db.begin().await?;
    let attempt = sqlx::query(
        "SELECT step_id, status, lease_until <= now() AS expired FROM attempt
         WHERE tenant_id = $1 AND attempt_id = $2 AND session_epoch = $3 AND lease_epoch = $4
         FOR UPDATE",
    )
    .bind(&identity.tenant_id)
    .bind(attempt_id)
    .bind(session_epoch)
    .bind(lease_epoch)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(attempt) = attempt else {
        bail!("attempt is not current");
    };
    let status: String = attempt.get("status");
    if status != "leased" && status != "running" {
        bail!("late result cannot overwrite");
    }
    if attempt.get::<bool, _>("expired") {
        let step_id: String = attempt.get("step_id");
        reclaim_attempt(&mut tx, &identity.tenant_id, attempt_id, &step_id).await?;
        tx.commit().await?;
        bail!("lease expired");
    }
    sqlx::query(
        "UPDATE attempt
         SET status = 'running', lease_until = now() + interval '90 seconds'
         WHERE tenant_id = $1 AND attempt_id = $2",
    )
    .bind(&identity.tenant_id)
    .bind(attempt_id)
    .execute(&mut *tx)
    .await?;
    let step_id: String = attempt.get("step_id");
    sqlx::query("UPDATE step SET state = 'running' WHERE tenant_id = $1 AND step_id = $2")
        .bind(&identity.tenant_id)
        .bind(&step_id)
        .execute(&mut *tx)
        .await?;
    let task_id: String =
        sqlx::query_scalar("SELECT task_id FROM step WHERE tenant_id = $1 AND step_id = $2")
            .bind(&identity.tenant_id)
            .bind(&step_id)
            .fetch_one(&mut *tx)
            .await?;
    sqlx::query(
        "UPDATE task SET state = 'running', state_version = state_version + 1
         WHERE tenant_id = $1 AND task_id = $2 AND state IN ('leased', 'running')",
    )
    .bind(&identity.tenant_id)
    .bind(&task_id)
    .execute(&mut *tx)
    .await?;
    if ack {
        append_event(&mut tx, &identity.tenant_id, &task_id, "acked").await?;
    }
    tx.commit().await?;
    load_attempt(db, identity, attempt_id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("attempt missing after update"))
}

pub async fn get_task(
    db: &Database,
    identity: &Identity,
    task_id: &str,
) -> Result<Option<serde_json::Value>> {
    let task = sqlx::query(
        "SELECT task_id, state, state_version FROM task
         WHERE tenant_id = $1 AND subject_id = $2 AND task_id = $3",
    )
    .bind(&identity.tenant_id)
    .bind(&identity.subject_id)
    .bind(task_id)
    .fetch_optional(db.pool())
    .await?;
    let Some(task) = task else {
        return Ok(None);
    };
    let attempt = sqlx::query(
        "SELECT a.attempt_id, a.lines, a.bytes, a.artifact_digest, a.status, a.executor_id, a.answer
         FROM attempt a JOIN step s ON s.tenant_id = a.tenant_id AND s.step_id = a.step_id
         WHERE a.tenant_id = $1 AND s.task_id = $2
         ORDER BY a.lease_epoch DESC LIMIT 1",
    )
    .bind(&identity.tenant_id)
    .bind(task_id)
    .fetch_optional(db.pool())
    .await?;
    Ok(Some(serde_json::json!({
        "task_id": task.get::<String, _>("task_id"),
        "state": task.get::<String, _>("state"),
        "state_version": task.get::<i64, _>("state_version"),
        "attempt": attempt.map(|row| serde_json::json!({
            "attempt_id": row.get::<String, _>("attempt_id"),
            "executor_id": row.get::<String, _>("executor_id"),
            "status": row.get::<String, _>("status"),
            "lines": row.get::<Option<i64>, _>("lines"),
            "bytes": row.get::<Option<i64>, _>("bytes"),
            "artifact_digest": row.get::<Option<String>, _>("artifact_digest"),
            "answer": row.get::<Option<String>, _>("answer"),
        }))
    })))
}

pub async fn list_task_events(
    db: &Database,
    identity: &Identity,
    task_id: &str,
    after: i64,
) -> Result<Option<serde_json::Value>> {
    let owned: Option<String> = sqlx::query_scalar(
        "SELECT task_id FROM task WHERE tenant_id = $1 AND subject_id = $2 AND task_id = $3",
    )
    .bind(&identity.tenant_id)
    .bind(&identity.subject_id)
    .bind(task_id)
    .fetch_optional(db.pool())
    .await?;
    if owned.is_none() {
        return Ok(None);
    }
    let rows = sqlx::query(
        "SELECT seq, event_type, occurred_at::text AS occurred_at, state_version
         FROM task_event
         WHERE tenant_id = $1 AND task_id = $2 AND seq > $3
         ORDER BY seq",
    )
    .bind(&identity.tenant_id)
    .bind(task_id)
    .bind(after)
    .fetch_all(db.pool())
    .await?;
    let events = rows
        .into_iter()
        .map(|row| {
            serde_json::json!({
                "protocol": "v1",
                "task_id": task_id,
                "seq": row.get::<i64, _>("seq"),
                "event_type": row.get::<String, _>("event_type"),
                "occurred_at": row.get::<String, _>("occurred_at"),
                "state_version": row.get::<i64, _>("state_version"),
            })
        })
        .collect::<Vec<_>>();
    Ok(Some(
        serde_json::json!({ "task_id": task_id, "events": events }),
    ))
}
