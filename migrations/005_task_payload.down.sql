ALTER TABLE task DROP COLUMN IF EXISTS payload;
DELETE FROM schema_migrations WHERE version = '005_task_payload';
