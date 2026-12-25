use anyhow::{Context, Result, bail};
use sqlx::postgres::PgPoolOptions;
use sqlx::{PgPool, Postgres, Transaction};
use std::path::{Path, PathBuf};
use std::time::Duration;
use time::OffsetDateTime;

#[derive(Clone)]
pub struct Database {
    pool: PgPool,
}

impl Database {
    pub async fn connect(url: &str) -> Result<Self> {
        let pool = PgPoolOptions::new()
            .max_connections(5)
            .acquire_timeout(Duration::from_secs(5))
            .connect(url)
            .await
            .context("connect postgres")?;
        Ok(Self { pool })
    }

    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    pub async fn ping(&self) -> Result<()> {
        sqlx::query_scalar::<_, i32>("SELECT 1")
            .fetch_one(&self.pool)
            .await
            .context("ping postgres")?;
        Ok(())
    }

    pub async fn now(&self) -> Result<OffsetDateTime> {
        let now: OffsetDateTime = sqlx::query_scalar("SELECT now()")
            .fetch_one(&self.pool)
            .await
            .context("read database time")?;
        Ok(now)
    }

    pub async fn begin(&self) -> Result<Transaction<'_, Postgres>> {
        self.pool.begin().await.context("begin transaction")
    }

    pub async fn migrate_up(&self, dir: &Path) -> Result<Vec<String>> {
        self.ensure_ledger().await?;
        let mut applied = Vec::new();
        for version in [
            "001_base",
            "002_identity",
            "003_registry",
            "004_runtime",
            "005_task_payload",
            "006_schedule",
            "007_attempt_answer",
            "008_schedule_ops",
        ] {
            if self.is_applied(version).await? {
                continue;
            }
            let sql = std::fs::read_to_string(dir.join(format!("{version}.sql")))
                .with_context(|| format!("read {version}.sql"))?;
            let mut tx = self.begin().await?;
            sqlx::raw_sql(&sql).execute(&mut *tx).await?;
            sqlx::query(
                "INSERT INTO schema_migrations (version) VALUES ($1) ON CONFLICT DO NOTHING",
            )
            .bind(version)
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
            applied.push(version.to_string());
        }
        Ok(applied)
    }

    pub async fn migrate_down(&self, dir: &Path) -> Result<Vec<String>> {
        self.ensure_ledger().await?;
        let mut reverted = Vec::new();
        for version in [
            "008_schedule_ops",
            "007_attempt_answer",
            "006_schedule",
            "005_task_payload",
            "004_runtime",
            "003_registry",
            "002_identity",
            "001_base",
        ] {
            if !self.is_applied(version).await? {
                continue;
            }
            let sql = std::fs::read_to_string(dir.join(format!("{version}.down.sql")))
                .with_context(|| format!("read {version}.down.sql"))?;
            let mut tx = self.begin().await?;
            sqlx::raw_sql(&sql).execute(&mut *tx).await?;
            tx.commit().await?;
            reverted.push(version.to_string());
        }
        Ok(reverted)
    }

    async fn ensure_ledger(&self) -> Result<()> {
        sqlx::raw_sql(
            "CREATE TABLE IF NOT EXISTS schema_migrations (
                version TEXT PRIMARY KEY,
                applied_at TIMESTAMPTZ NOT NULL DEFAULT now()
            )",
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn is_applied(&self, version: &str) -> Result<bool> {
        let found: Option<String> =
            sqlx::query_scalar("SELECT version FROM schema_migrations WHERE version = $1")
                .bind(version)
                .fetch_optional(&self.pool)
                .await?;
        Ok(found.is_some())
    }
}

pub fn migrations_dir() -> Result<PathBuf> {
    let from_env = std::env::var("ROAMSHIFT_MIGRATIONS").ok();
    if let Some(path) = from_env {
        return Ok(PathBuf::from(path));
    }
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let dir = manifest.join("../../migrations");
    if dir.is_dir() {
        Ok(dir)
    } else {
        bail!("migrations directory is missing")
    }
}
