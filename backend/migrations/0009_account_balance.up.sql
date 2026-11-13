-- Account balance in one SECURITY DEFINER call: access is checked once per account instead of
-- entry_read RLS running per entry row (and again per split-child probe), 190-277 ms -> see
-- sql-checks/balance_bench.sql. Split parents are left out; their parts count instead.
CREATE FUNCTION pw_account_balance(acc uuid) RETURNS numeric
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = public, pg_temp AS $$
    SELECT a.initial_balance + COALESCE((SELECT sum(e.amount) FROM entry e
                                         WHERE e.account_id = a.id
                                           AND NOT EXISTS (SELECT 1 FROM entry c WHERE c.split_parent_id = e.id)), 0)
    FROM account a WHERE a.id = acc AND pw_account_access(acc) IS NOT NULL
$$;
ALTER FUNCTION pw_account_balance(uuid) OWNER TO pwallet_rls;
REVOKE EXECUTE ON FUNCTION pw_account_balance(uuid) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION pw_account_balance(uuid) TO pwallet_app;
