ALTER TABLE attempt DROP COLUMN IF EXISTS answer;
DELETE FROM schema_migrations WHERE version = '007_attempt_answer';
