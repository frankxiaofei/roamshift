DROP TABLE IF EXISTS audit_clock;
DROP TABLE IF EXISTS tenant;
DELETE FROM schema_migrations WHERE version = '001_base';
