CREATE TABLE IF NOT EXISTS principal (
    tenant_id TEXT NOT NULL REFERENCES tenant (tenant_id),
    subject_id TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('user', 'service', 'device', 'workload')),
    token_digest TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    revoked_at TIMESTAMPTZ,
    PRIMARY KEY (tenant_id, subject_id)
);

CREATE UNIQUE INDEX IF NOT EXISTS principal_token_digest_uidx
    ON principal (token_digest)
    WHERE revoked_at IS NULL;

CREATE TABLE IF NOT EXISTS device_binding (
    tenant_id TEXT NOT NULL,
    device_id TEXT NOT NULL,
    subject_id TEXT NOT NULL,
    bound_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    unbound_at TIMESTAMPTZ,
    PRIMARY KEY (tenant_id, device_id),
    FOREIGN KEY (tenant_id, subject_id) REFERENCES principal (tenant_id, subject_id)
);

CREATE TABLE IF NOT EXISTS private_object (
    tenant_id TEXT NOT NULL,
    object_id TEXT NOT NULL,
    subject_id TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, object_id),
    FOREIGN KEY (tenant_id, subject_id) REFERENCES principal (tenant_id, subject_id)
);

CREATE TABLE IF NOT EXISTS auth_audit (
    audit_id BIGSERIAL PRIMARY KEY,
    occurred_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    tenant_id TEXT,
    subject_id TEXT,
    action TEXT NOT NULL,
    outcome TEXT NOT NULL,
    public_reason TEXT NOT NULL
);

INSERT INTO schema_migrations (version)
VALUES ('002_identity')
ON CONFLICT (version) DO NOTHING;
