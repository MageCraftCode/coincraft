-- EXPLAIN (ANALYZE, BUFFERS) of routes::accounts::account_out (GET /api/accounts) on the
-- visibility_seed.sql data, for an owner (u1) and a viewer/editor (u2); plans are printed;
-- run after VACUUM ANALYZE; target < 50 ms each (needs 0009).
SET ROLE coincraft_app;
BEGIN; SELECT set_config('app.user_id','00000000-0000-0000-0000-000000000001',true) \g /dev/null
EXPLAIN (ANALYZE, BUFFERS)
SELECT a.id, a.name, a.currency, a.type, a.initial_balance, a.balance_limit, a.archived,
       a.sort_order, pw_account_access(a.id),
       (a.owner_id <> pw_uid() OR EXISTS (SELECT 1 FROM account_share s WHERE s.account_id = a.id)),
       pw_account_balance(a.id)
FROM account a WHERE (NULL::uuid IS NULL OR a.id = NULL)
ORDER BY a.sort_order, lower(a.name), a.id;
ROLLBACK;
BEGIN; SELECT set_config('app.user_id','00000000-0000-0000-0000-000000000002',true) \g /dev/null
EXPLAIN (ANALYZE, BUFFERS)
SELECT a.id, a.name, a.currency, a.type, a.initial_balance, a.balance_limit, a.archived,
       a.sort_order, pw_account_access(a.id),
       (a.owner_id <> pw_uid() OR EXISTS (SELECT 1 FROM account_share s WHERE s.account_id = a.id)),
       pw_account_balance(a.id)
FROM account a WHERE (NULL::uuid IS NULL OR a.id = NULL)
ORDER BY a.sort_order, lower(a.name), a.id;
ROLLBACK;
