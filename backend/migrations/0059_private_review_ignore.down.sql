-- Older importers cannot interpret the literal matcher.
ALTER TABLE bank_pattern NO FORCE ROW LEVEL SECURITY;
DELETE FROM bank_pattern WHERE pattern ? 'exact_subject';
ALTER TABLE bank_pattern FORCE ROW LEVEL SECURITY;
DROP INDEX bank_pattern_review_ignore_unique;
DROP POLICY bank_pattern_review_ignore_owner ON bank_pattern;
ALTER TABLE bank_pattern DROP CONSTRAINT bank_pattern_review_ignore_private;
