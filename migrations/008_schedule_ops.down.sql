DROP TABLE IF EXISTS handoff;
ALTER TABLE schedule DROP COLUMN IF EXISTS handoff_id;
ALTER TABLE schedule DROP COLUMN IF EXISTS cancelled;
DELETE FROM schema_migrations WHERE version = '008_schedule_ops';
