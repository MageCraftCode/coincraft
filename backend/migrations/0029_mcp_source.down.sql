DROP INDEX entry_idempotency;
CREATE UNIQUE INDEX entry_idempotency ON entry (account_id, idempotency_key) WHERE idempotency_key IS NOT NULL;
DROP INDEX recurrence_rule_idempotency;
ALTER TABLE recurrence_rule DROP COLUMN idempotency_key;
DROP INDEX budget_idempotency;
ALTER TABLE budget DROP COLUMN idempotency_key;
ALTER TABLE entry DROP COLUMN source;
