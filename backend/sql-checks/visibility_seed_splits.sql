-- After visibility_seed.sql on a DB at 0009+: split 3000 expenses into two parts each (6000 parts),
-- so the bench sees split parents. Scratch DB only; triggers are off for the bulk load (superuser).
SET session_replication_role = replica;
BEGIN;
CREATE TEMP TABLE sp AS SELECT id, account_id, amount, occurred_at, created_by FROM entry
WHERE split_parent_id IS NULL AND kind = 'expense' AND amount <= -2 ORDER BY id LIMIT 3000;
INSERT INTO entry (account_id, kind, amount, currency, occurred_at, split_parent_id, created_by)
SELECT account_id, 'expense', trunc(amount / 2), 'CRC', occurred_at, id, created_by FROM sp
UNION ALL
SELECT account_id, 'expense', amount - trunc(amount / 2), 'CRC', occurred_at, id, created_by FROM sp;
COMMIT;
SET session_replication_role = origin;
VACUUM ANALYZE;
SELECT count(*) AS parts FROM entry WHERE split_parent_id IS NOT NULL;
