-- A merchant rule may match by regex (`merchant_pattern`) instead of one exact merchant (`merchant_norm`).
-- Patterns are matched in Rust only, never by Postgres `~`. Learned rules stay exact. No RLS change: bank_rule
-- already has it, and a column follows its table's policies.
ALTER TABLE bank_rule ALTER COLUMN merchant_norm DROP NOT NULL;
ALTER TABLE bank_rule ADD COLUMN merchant_pattern text CHECK (length(merchant_pattern) BETWEEN 1 AND 200);
ALTER TABLE bank_rule ADD CONSTRAINT bank_rule_one_matcher CHECK ((merchant_norm IS NULL) <> (merchant_pattern IS NULL));
ALTER TABLE bank_rule ADD CONSTRAINT bank_rule_pattern_manual CHECK (merchant_pattern IS NULL OR origin = 'manual');
ALTER TABLE bank_rule ADD CONSTRAINT bank_rule_pattern_unique UNIQUE (owner_id, merchant_pattern);
