DROP TABLE IF EXISTS executor_binding;
DROP TABLE IF EXISTS executor;
DROP TABLE IF EXISTS capability_release;
DROP TABLE IF EXISTS agent;
DELETE FROM schema_migrations WHERE version = '003_registry';
