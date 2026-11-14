-- Retry key for account creation (MCP and API clients): same owner + key returns the same account.
ALTER TABLE account ADD COLUMN idempotency_key text CHECK (idempotency_key IS NULL OR length(idempotency_key) BETWEEN 1 AND 100);
CREATE UNIQUE INDEX account_idempotency ON account (owner_id, idempotency_key) WHERE idempotency_key IS NOT NULL;
