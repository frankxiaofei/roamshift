ALTER TABLE schedule
    ADD COLUMN IF NOT EXISTS cancelled BOOLEAN NOT NULL DEFAULT FALSE;

ALTER TABLE schedule
    ADD COLUMN IF NOT EXISTS handoff_id TEXT;

CREATE TABLE IF NOT EXISTS handoff (
    tenant_id TEXT NOT NULL,
    handoff_id TEXT NOT NULL,
    schedule_id TEXT NOT NULL,
    subject_id TEXT NOT NULL,
    source_owner TEXT NOT NULL,
    target_owner TEXT NOT NULL,
    cutover_at TIMESTAMPTZ NOT NULL,
    owner_epoch BIGINT NOT NULL,
    revision BIGINT NOT NULL,
    state TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, handoff_id)
);

CREATE INDEX IF NOT EXISTS handoff_schedule_idx
    ON handoff (tenant_id, schedule_id, state);

INSERT INTO schema_migrations (version)
VALUES ('008_schedule_ops')
ON CONFLICT (version) DO NOTHING;
