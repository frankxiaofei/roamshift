DROP TABLE IF EXISTS task_event;
DROP TABLE IF EXISTS attempt;
DROP TABLE IF EXISTS step;
DROP TABLE IF EXISTS task;
DELETE FROM schema_migrations WHERE version = '004_runtime';
