use crate::auth::Identity;
use crate::db::Database;
use anyhow::{Result, bail};
use roamshift_protocol::messages::{CapabilityDecl, CreateAgentRequest, RegisterExecutorRequest};
use roamshift_protocol::validate::{validate_create_agent, validate_register};
use sqlx::Row;
use uuid::Uuid;

pub async fn create_agent(
    db: &Database,
    identity: &Identity,
    request: &CreateAgentRequest,
) -> Result<serde_json::Value> {
    validate_create_agent(request).map_err(|err| anyhow::anyhow!(err.public_reason))?;
    let agent_id = format!("agent-{}", Uuid::new_v4().simple());
    let mut tx = db.begin().await?;
    sqlx::query("INSERT INTO agent (tenant_id, agent_id, name) VALUES ($1, $2, $3)")
        .bind(&identity.tenant_id)
        .bind(&agent_id)
        .bind(&request.name)
        .execute(&mut *tx)
        .await?;
    let mut releases = Vec::new();
    for capability in &request.capabilities {
        let release_id = insert_draft(&mut tx, identity, &agent_id, capability).await?;
        releases.push(release_id);
    }
    tx.commit().await?;
    Ok(serde_json::json!({
        "agent_id": agent_id,
        "release_ids": releases,
        "status": "draft"
    }))
}

async fn insert_draft(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    identity: &Identity,
    agent_id: &str,
    capability: &CapabilityDecl,
) -> Result<String> {
    let release_id = format!("rel-{}", Uuid::new_v4().simple());
    sqlx::query(
        "INSERT INTO capability_release (
            tenant_id, release_id, agent_id, capability_id, version, schema_digest,
            scope, effect, adapter, status
        ) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,'draft')",
    )
    .bind(&identity.tenant_id)
    .bind(&release_id)
    .bind(agent_id)
    .bind(&capability.capability_id)
    .bind(&capability.version)
    .bind(&capability.schema_digest)
    .bind(match capability.scope {
        roamshift_protocol::messages::DataScope::LocalOnly => "local_only",
        roamshift_protocol::messages::DataScope::ApprovedSnapshot => "approved_snapshot",
        roamshift_protocol::messages::DataScope::Tenant => "tenant",
    })
    .bind(match capability.effect {
        roamshift_protocol::messages::Effect::Read => "read",
        roamshift_protocol::messages::Effect::Write => "write",
    })
    .bind(&capability.adapter)
    .execute(&mut **tx)
    .await?;
    Ok(release_id)
}

pub async fn publish(
    db: &Database,
    identity: &Identity,
    release_id: &str,
) -> Result<serde_json::Value> {
    let updated = sqlx::query(
        "UPDATE capability_release
         SET status = 'published', published_at = now()
         WHERE tenant_id = $1 AND release_id = $2 AND status = 'draft'",
    )
    .bind(&identity.tenant_id)
    .bind(release_id)
    .execute(db.pool())
    .await?;
    if updated.rows_affected() != 1 {
        bail!("release is not a publishable draft");
    }
    Ok(serde_json::json!({"release_id": release_id, "status": "published"}))
}

pub async fn drain(
    db: &Database,
    identity: &Identity,
    release_id: &str,
) -> Result<serde_json::Value> {
    let updated = sqlx::query(
        "UPDATE capability_release
         SET status = 'draining'
         WHERE tenant_id = $1 AND release_id = $2 AND status = 'published'",
    )
    .bind(&identity.tenant_id)
    .bind(release_id)
    .execute(db.pool())
    .await?;
    if updated.rows_affected() != 1 {
        bail!("release is not published");
    }
    Ok(serde_json::json!({"release_id": release_id, "status": "draining"}))
}

#[allow(dead_code)]
pub async fn rewrite_published(
    db: &Database,
    identity: &Identity,
    release_id: &str,
    digest: &str,
) -> Result<()> {
    let status: Option<String> = sqlx::query_scalar(
        "SELECT status FROM capability_release WHERE tenant_id = $1 AND release_id = $2",
    )
    .bind(&identity.tenant_id)
    .bind(release_id)
    .fetch_optional(db.pool())
    .await?;
    match status.as_deref() {
        Some("published" | "draining" | "retired") => bail!("published versions are immutable"),
        Some("draft") => {
            sqlx::query(
                "UPDATE capability_release SET schema_digest = $1
                 WHERE tenant_id = $2 AND release_id = $3 AND status = 'draft'",
            )
            .bind(digest)
            .bind(&identity.tenant_id)
            .bind(release_id)
            .execute(db.pool())
            .await?;
            Ok(())
        }
        _ => bail!("release is not visible"),
    }
}

pub async fn register_executor(
    db: &Database,
    identity: &Identity,
    request: &RegisterExecutorRequest,
) -> Result<serde_json::Value> {
    validate_register(request).map_err(|err| anyhow::anyhow!(err.public_reason))?;
    if let Some(existing) = sqlx::query(
        "SELECT executor_id, session_epoch FROM executor
         WHERE tenant_id = $1 AND subject_id = $2 AND start_id = $3 AND revoked_at IS NULL",
    )
    .bind(&identity.tenant_id)
    .bind(&identity.subject_id)
    .bind(request.start_id.as_str())
    .fetch_optional(db.pool())
    .await?
    {
        return Ok(serde_json::json!({
            "protocol": "v1",
            "executor_id": existing.get::<String, _>("executor_id"),
            "session_epoch": existing.get::<i64, _>("session_epoch"),
            "heartbeat_interval_ms": 15000,
            "expires_at": expires_at(db).await?,
        }));
    }

    let mut published = Vec::new();
    for version in &request.capability_versions {
        let release_id: Option<String> = sqlx::query_scalar(
            "SELECT release_id FROM capability_release
             WHERE tenant_id = $1 AND status = 'published'
               AND capability_id || '@' || version = $2",
        )
        .bind(&identity.tenant_id)
        .bind(version)
        .fetch_optional(db.pool())
        .await?;
        let Some(release_id) = release_id else {
            bail!("capability version is not published");
        };
        published.push(release_id);
    }

    let previous: Option<(String, i64)> = sqlx::query_as(
        "SELECT executor_id, session_epoch FROM executor
         WHERE tenant_id = $1 AND subject_id = $2 AND environment = $3 AND revoked_at IS NULL
         ORDER BY session_epoch DESC LIMIT 1",
    )
    .bind(&identity.tenant_id)
    .bind(&identity.subject_id)
    .bind(&request.environment)
    .fetch_optional(db.pool())
    .await?;
    let executor_id = previous
        .as_ref()
        .map(|item| item.0.clone())
        .unwrap_or_else(|| format!("exec-{}", Uuid::new_v4().simple()));
    let session_epoch = previous.map(|item| item.1 + 1).unwrap_or(1);
    let mut tx = db.begin().await?;
    if session_epoch > 1 {
        sqlx::query(
            "UPDATE executor
             SET session_epoch = $1, start_id = $2, last_seen_at = now(), heartbeat_seq = 0, draining = FALSE
             WHERE tenant_id = $3 AND executor_id = $4",
        )
        .bind(session_epoch)
        .bind(request.start_id.as_str())
        .bind(&identity.tenant_id)
        .bind(&executor_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        return Ok(serde_json::json!({
            "protocol": "v1",
            "executor_id": executor_id,
            "session_epoch": session_epoch,
            "heartbeat_interval_ms": 15000,
            "expires_at": expires_at(db).await?,
        }));
    }
    sqlx::query(
        "INSERT INTO executor (
            tenant_id, executor_id, subject_id, environment, session_epoch, start_id, capacity
        ) VALUES ($1,$2,$3,$4,$5,$6,$7)",
    )
    .bind(&identity.tenant_id)
    .bind(&executor_id)
    .bind(&identity.subject_id)
    .bind(&request.environment)
    .bind(session_epoch)
    .bind(request.start_id.as_str())
    .bind(request.capacity as i32)
    .execute(&mut *tx)
    .await?;
    for release_id in published {
        sqlx::query(
            "INSERT INTO executor_binding (tenant_id, executor_id, release_id) VALUES ($1,$2,$3)",
        )
        .bind(&identity.tenant_id)
        .bind(&executor_id)
        .bind(release_id)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(serde_json::json!({
        "protocol": "v1",
        "executor_id": executor_id,
        "session_epoch": session_epoch,
        "heartbeat_interval_ms": 15000,
        "expires_at": expires_at(db).await?,
    }))
}

pub async fn list_executors(db: &Database, identity: &Identity) -> Result<serde_json::Value> {
    let rows = sqlx::query(
        "SELECT executor_id, environment, session_epoch, draining
         FROM executor
         WHERE tenant_id = $1 AND revoked_at IS NULL
           AND last_seen_at > now() - interval '45 seconds'
         ORDER BY executor_id",
    )
    .bind(&identity.tenant_id)
    .fetch_all(db.pool())
    .await?;
    let items: Vec<_> = rows
        .into_iter()
        .map(|row| {
            serde_json::json!({
                "executor_id": row.get::<String, _>("executor_id"),
                "environment": row.get::<String, _>("environment"),
                "session_epoch": row.get::<i64, _>("session_epoch"),
                "draining": row.get::<bool, _>("draining"),
            })
        })
        .collect();
    Ok(serde_json::json!({ "executors": items }))
}

pub async fn drain_executor(
    db: &Database,
    identity: &Identity,
    executor_id: &str,
) -> Result<serde_json::Value> {
    let updated = sqlx::query(
        "UPDATE executor SET draining = TRUE
         WHERE tenant_id = $1 AND executor_id = $2 AND subject_id = $3 AND revoked_at IS NULL",
    )
    .bind(&identity.tenant_id)
    .bind(executor_id)
    .bind(&identity.subject_id)
    .execute(db.pool())
    .await?;
    if updated.rows_affected() != 1 {
        bail!("executor is not visible");
    }
    Ok(serde_json::json!({"executor_id": executor_id, "draining": true}))
}

pub async fn heartbeat(
    db: &Database,
    identity: &Identity,
    executor_id: &str,
    session_epoch: i64,
    seq: i64,
) -> Result<serde_json::Value> {
    let updated = sqlx::query(
        "UPDATE executor
         SET last_seen_at = now(), heartbeat_seq = $1
         WHERE tenant_id = $2 AND executor_id = $3 AND subject_id = $4
           AND session_epoch = $5 AND heartbeat_seq < $1
           AND revoked_at IS NULL AND draining = FALSE",
    )
    .bind(seq)
    .bind(&identity.tenant_id)
    .bind(executor_id)
    .bind(&identity.subject_id)
    .bind(session_epoch)
    .execute(db.pool())
    .await?;
    if updated.rows_affected() != 1 {
        bail!("heartbeat rejected");
    }
    Ok(serde_json::json!({
        "executor_id": executor_id,
        "seq": seq,
        "expires_at": expires_at(db).await?,
    }))
}

async fn expires_at(db: &Database) -> Result<String> {
    let now = db.now().await?;
    Ok((now + time::Duration::seconds(45)).to_string())
}
