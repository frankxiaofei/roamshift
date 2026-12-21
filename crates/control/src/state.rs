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
    sqlx::query(
        "INSERT INTO task (tenant_id, task_id, subject_id, request_key, payload_digest, state)
         VALUES ($1,$2,$3,$4,$5,'queued')",
    )
    .bind(&identity.tenant_id)
    .bind(&task_id)
    .bind(&identity.subject_id)
    .bind(request_key)
    .bind(&digest)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO step (tenant_id, step_id, task_id, capability_version, state, input_digest)
         VALUES ($1,$2,$3,'file.measure@1','queued',$4)",
    )
    .bind(&identity.tenant_id)
    .bind(&step_id)
    .bind(&task_id)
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

pub async fn claim(
    db: &Database,
    identity: &Identity,
    executor_id: &str,
    session_epoch: i64,
) -> Result<Option<serde_json::Value>> {
    let mut tx = db.begin().await?;
    let executor = sqlx::query(
        "SELECT executor_id FROM executor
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
    if executor.is_none() {
        bail!("executor cannot claim");
    }
    let step = sqlx::query(
        "SELECT step_id, task_id, input_digest, capability_version
         FROM step WHERE tenant_id = $1 AND state = 'queued'
         ORDER BY step_id LIMIT 1 FOR UPDATE",
    )
    .bind(&identity.tenant_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(step) = step else {
        tx.commit().await?;
        return Ok(None);
    };
    let attempt_id = format!("att-{}", Uuid::new_v4().simple());
    let step_id: String = step.get("step_id");
    let task_id: String = step.get("task_id");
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
    tx.commit().await?;
    Ok(Some(serde_json::json!({
        "task_id": task_id,
        "step_id": step_id,
        "attempt_id": attempt_id,
        "executor_id": executor_id,
        "session_epoch": session_epoch,
        "lease_epoch": 1,
        "capability_version": step.get::<String, _>("capability_version"),
        "input_digest": step.get::<String, _>("input_digest"),
    })))
}

pub struct CompleteReport<'a> {
    pub attempt_id: &'a str,
    pub session_epoch: i64,
    pub lease_epoch: i64,
    pub artifact_digest: &'a str,
    pub lines: i64,
    pub bytes: i64,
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
    } = report;
    let mut tx = db.begin().await?;
    let attempt = sqlx::query(
        "SELECT step_id, executor_id, status FROM attempt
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
    sqlx::query(
        "UPDATE attempt SET status = 'succeeded', artifact_digest = $1, lines = $2, bytes = $3
         WHERE tenant_id = $4 AND attempt_id = $5",
    )
    .bind(artifact_digest)
    .bind(lines)
    .bind(bytes)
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
        "SELECT a.attempt_id, a.lines, a.bytes, a.artifact_digest, a.status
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
            "status": row.get::<String, _>("status"),
            "lines": row.get::<Option<i64>, _>("lines"),
            "bytes": row.get::<Option<i64>, _>("bytes"),
            "artifact_digest": row.get::<Option<String>, _>("artifact_digest"),
        }))
    })))
}
