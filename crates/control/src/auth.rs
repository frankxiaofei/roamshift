use crate::db::Database;
use anyhow::{Context, Result};
use sha2::{Digest, Sha256};
use sqlx::Row;

#[derive(Clone, Debug)]
pub struct Identity {
    pub tenant_id: String,
    pub subject_id: String,
    pub kind: String,
}

pub fn digest_token(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

pub async fn authenticate(db: &Database, token: &str) -> Result<Option<Identity>> {
    let digest = digest_token(token);
    let row = sqlx::query(
        "SELECT tenant_id, subject_id, kind
         FROM principal
         WHERE token_digest = $1 AND revoked_at IS NULL",
    )
    .bind(digest)
    .fetch_optional(db.pool())
    .await
    .context("lookup principal")?;
    Ok(row.map(|row| Identity {
        tenant_id: row.get("tenant_id"),
        subject_id: row.get("subject_id"),
        kind: row.get("kind"),
    }))
}

pub async fn audit(
    db: &Database,
    identity: Option<&Identity>,
    action: &str,
    outcome: &str,
    public_reason: &str,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO auth_audit (tenant_id, subject_id, action, outcome, public_reason)
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(identity.map(|item| item.tenant_id.as_str()))
    .bind(identity.map(|item| item.subject_id.as_str()))
    .bind(action)
    .bind(outcome)
    .bind(public_reason)
    .execute(db.pool())
    .await?;
    Ok(())
}

pub async fn load_private_object(
    db: &Database,
    identity: &Identity,
    object_id: &str,
) -> Result<Option<String>> {
    let row = sqlx::query(
        "SELECT object_id FROM private_object
         WHERE tenant_id = $1 AND object_id = $2 AND subject_id = $3",
    )
    .bind(&identity.tenant_id)
    .bind(object_id)
    .bind(&identity.subject_id)
    .fetch_optional(db.pool())
    .await?;
    Ok(row.map(|row| row.get("object_id")))
}

pub async fn device_bound(db: &Database, identity: &Identity, device_id: &str) -> Result<bool> {
    let found: Option<String> = sqlx::query_scalar(
        "SELECT device_id FROM device_binding
         WHERE tenant_id = $1 AND device_id = $2 AND subject_id = $3 AND unbound_at IS NULL",
    )
    .bind(&identity.tenant_id)
    .bind(device_id)
    .bind(&identity.subject_id)
    .fetch_optional(db.pool())
    .await?;
    Ok(found.is_some())
}
