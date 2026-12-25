CREATE TABLE IF NOT EXISTS task (
    tenant_id TEXT NOT NULL,
    task_id TEXT NOT NULL,
    subject_id TEXT NOT NULL,
    request_key TEXT NOT NULL,
    payload_digest TEXT NOT NULL,
    state TEXT NOT NULL,
    state_version BIGINT NOT NULL DEFAULT 1,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, task_id),
    UNIQUE (tenant_id, subject_id, request_key)
);

CREATE TABLE IF NOT EXISTS step (
    tenant_id TEXT NOT NULL,
    step_id TEXT NOT NULL,
    task_id TEXT NOT NULL,
    capability_version TEXT NOT NULL,
    state TEXT NOT NULL,
    input_digest TEXT NOT NULL,
    PRIMARY KEY (tenant_id, step_id),
    FOREIGN KEY (tenant_id, task_id) REFERENCES task (tenant_id, task_id)
);

CREATE TABLE IF NOT EXISTS attempt (
    tenant_id TEXT NOT NULL,
    attempt_id TEXT NOT NULL,
    step_id TEXT NOT NULL,
    executor_id TEXT NOT NULL,
    session_epoch BIGINT NOT NULL,
    lease_epoch BIGINT NOT NULL,
    lease_until TIMESTAMPTZ NOT NULL,
    status TEXT NOT NULL,
    artifact_digest TEXT,
    lines BIGINT,
    bytes BIGINT,
    PRIMARY KEY (tenant_id, attempt_id)
);

CREATE UNIQUE INDEX IF NOT EXISTS attempt_one_active_step
    ON attempt (tenant_id, step_id)
    WHERE status IN ('leased', 'running');

CREATE TABLE IF NOT EXISTS task_event (
    tenant_id TEXT NOT NULL,
    task_id TEXT NOT NULL,
    seq BIGINT NOT NULL,
    event_type TEXT NOT NULL,
    occurred_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    state_version BIGINT NOT NULL,
    PRIMARY KEY (tenant_id, task_id, seq)
);

INSERT INTO schema_migrations (version)
VALUES ('004_runtime')
ON CONFLICT (version) DO NOTHING;
