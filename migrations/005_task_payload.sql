ALTER TABLE task
    ADD COLUMN IF NOT EXISTS payload JSONB NOT NULL DEFAULT '{}'::jsonb;

INSERT INTO schema_migrations (version)
VALUES ('005_task_payload')
ON CONFLICT (version) DO NOTHING;
