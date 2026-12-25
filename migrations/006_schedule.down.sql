DROP TABLE IF EXISTS occurrence;
DROP TABLE IF EXISTS schedule;
DELETE FROM schema_migrations WHERE version = '006_schedule';
