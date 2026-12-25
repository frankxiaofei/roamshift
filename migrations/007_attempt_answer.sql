ALTER TABLE attempt
    ADD COLUMN IF NOT EXISTS answer TEXT;

INSERT INTO schema_migrations (version)
VALUES ('007_attempt_answer')
ON CONFLICT (version) DO NOTHING;
