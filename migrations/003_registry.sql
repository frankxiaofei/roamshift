CREATE TABLE IF NOT EXISTS agent (
    tenant_id TEXT NOT NULL REFERENCES tenant (tenant_id),
    agent_id TEXT NOT NULL,
    name TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, agent_id)
);

CREATE TABLE IF NOT EXISTS capability_release (
    tenant_id TEXT NOT NULL,
    release_id TEXT NOT NULL,
    agent_id TEXT NOT NULL,
    capability_id TEXT NOT NULL,
    version TEXT NOT NULL,
    schema_digest TEXT NOT NULL,
    scope TEXT NOT NULL,
    effect TEXT NOT NULL,
    adapter TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('draft', 'published', 'draining', 'retired')),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    published_at TIMESTAMPTZ,
    PRIMARY KEY (tenant_id, release_id),
    UNIQUE (tenant_id, agent_id, capability_id, version),
    FOREIGN KEY (tenant_id, agent_id) REFERENCES agent (tenant_id, agent_id)
);

CREATE TABLE IF NOT EXISTS executor (
    tenant_id TEXT NOT NULL,
    executor_id TEXT NOT NULL,
    subject_id TEXT NOT NULL,
    environment TEXT NOT NULL,
    session_epoch BIGINT NOT NULL,
    start_id TEXT NOT NULL,
    capacity INTEGER NOT NULL CHECK (capacity > 0),
    reserved INTEGER NOT NULL DEFAULT 0 CHECK (reserved >= 0),
    last_seen_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    heartbeat_seq BIGINT NOT NULL DEFAULT 0,
    draining BOOLEAN NOT NULL DEFAULT FALSE,
    revoked_at TIMESTAMPTZ,
    PRIMARY KEY (tenant_id, executor_id),
    UNIQUE (tenant_id, subject_id, start_id)
);

CREATE TABLE IF NOT EXISTS executor_binding (
    tenant_id TEXT NOT NULL,
    executor_id TEXT NOT NULL,
    release_id TEXT NOT NULL,
    PRIMARY KEY (tenant_id, executor_id, release_id),
    FOREIGN KEY (tenant_id, executor_id) REFERENCES executor (tenant_id, executor_id),
    FOREIGN KEY (tenant_id, release_id) REFERENCES capability_release (tenant_id, release_id)
);

CREATE OR REPLACE FUNCTION forbid_published_release_rewrite()
RETURNS trigger AS $$
BEGIN
    IF OLD.status IN ('published', 'draining', 'retired') AND (
        NEW.schema_digest IS DISTINCT FROM OLD.schema_digest
        OR NEW.capability_id IS DISTINCT FROM OLD.capability_id
        OR NEW.version IS DISTINCT FROM OLD.version
        OR NEW.scope IS DISTINCT FROM OLD.scope
        OR NEW.effect IS DISTINCT FROM OLD.effect
    ) THEN
        RAISE EXCEPTION 'published capability versions are immutable';
    END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

DROP TRIGGER IF EXISTS capability_release_immutable ON capability_release;
CREATE TRIGGER capability_release_immutable
BEFORE UPDATE ON capability_release
FOR EACH ROW EXECUTE FUNCTION forbid_published_release_rewrite();

INSERT INTO schema_migrations (version)
VALUES ('003_registry')
ON CONFLICT (version) DO NOTHING;
