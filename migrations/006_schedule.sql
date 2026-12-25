CREATE TABLE IF NOT EXISTS schedule (
    tenant_id TEXT NOT NULL,
    schedule_id TEXT NOT NULL,
    subject_id TEXT NOT NULL,
    timezone TEXT NOT NULL,
    rule TEXT NOT NULL,
    version_semantics TEXT NOT NULL,
    grace_ms BIGINT NOT NULL,
    enabled BOOLEAN NOT NULL,
    owner TEXT NOT NULL,
    owner_epoch BIGINT NOT NULL,
    revision BIGINT NOT NULL,
    next_fire_at TIMESTAMPTZ NOT NULL,
    payload JSONB NOT NULL DEFAULT '{}'::jsonb,
    input_digest TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, schedule_id)
);

CREATE INDEX IF NOT EXISTS schedule_due_idx
    ON schedule (enabled, next_fire_at)
    WHERE enabled = TRUE;

CREATE TABLE IF NOT EXISTS occurrence (
    tenant_id TEXT NOT NULL,
    schedule_id TEXT NOT NULL,
    fire_at_utc TIMESTAMPTZ NOT NULL,
    revision BIGINT NOT NULL,
    owner_epoch BIGINT NOT NULL,
    task_id TEXT,
    outcome TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, schedule_id, fire_at_utc)
);

INSERT INTO schema_migrations (version)
VALUES ('006_schedule')
ON CONFLICT (version) DO NOTHING;
