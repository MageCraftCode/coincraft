-- bank_rule is FORCE RLS: without this a non-superuser owner would delete nothing (LESSONS 1).
SET LOCAL row_security = off;
DELETE FROM bank_rule WHERE merchant_pattern IS NOT NULL;
ALTER TABLE bank_rule DROP CONSTRAINT bank_rule_pattern_unique;
ALTER TABLE bank_rule DROP CONSTRAINT bank_rule_pattern_manual;
ALTER TABLE bank_rule DROP CONSTRAINT bank_rule_one_matcher;
ALTER TABLE bank_rule DROP COLUMN merchant_pattern;
ALTER TABLE bank_rule ALTER COLUMN merchant_norm SET NOT NULL;
