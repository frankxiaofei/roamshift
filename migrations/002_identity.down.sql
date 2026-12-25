DROP TABLE IF EXISTS auth_audit;
DROP TABLE IF EXISTS private_object;
DROP TABLE IF EXISTS device_binding;
DROP TABLE IF EXISTS principal;
DELETE FROM schema_migrations WHERE version = '002_identity';
