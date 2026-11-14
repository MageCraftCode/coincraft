DROP INDEX account_idempotency;
ALTER TABLE account DROP COLUMN idempotency_key;
