-- MCP writes: who created an entry ("mcp:<token name>"), and retry keys for budgets and recurrence rules
-- (entries and transfers already have theirs).
ALTER TABLE entry ADD COLUMN source text CHECK (source IS NULL OR length(source) <= 120);
ALTER TABLE budget ADD COLUMN idempotency_key text CHECK (idempotency_key IS NULL OR length(idempotency_key) BETWEEN 1 AND 100);
CREATE UNIQUE INDEX budget_idempotency ON budget (owner_id, idempotency_key) WHERE idempotency_key IS NOT NULL;
ALTER TABLE recurrence_rule ADD COLUMN idempotency_key text CHECK (idempotency_key IS NULL OR length(idempotency_key) BETWEEN 1 AND 100);
CREATE UNIQUE INDEX recurrence_rule_idempotency ON recurrence_rule (created_by, idempotency_key) WHERE idempotency_key IS NOT NULL;
-- Entry and transfer keys belong to the creating user: two members of a shared account may use the same key.
DROP INDEX entry_idempotency;
CREATE UNIQUE INDEX entry_idempotency ON entry (account_id, created_by, idempotency_key) WHERE idempotency_key IS NOT NULL;
