-- EXPLAIN (ANALYZE, BUFFERS) of the four sharing::entries_where queries (entries, split parents,
-- tags, fx rates) over one month, as the SQL stands in sharing.rs — keep it in sync when that SQL
-- changes. Needs the current schema (0011+); seed with visibility_seed.sql (+ visibility_seed_splits.sql).
-- User: `-v uid=…` (default the viewer, user 2; user 1 is an owner).
-- Target: < 50 ms warm each, after VACUUM ANALYZE.
-- Worst case (every row converted): after the seeds, add ~396 days of rates and make u2 USD:
--   INSERT INTO fx_rate (day,base,quote,buy,sell,source) SELECT d::date,'USD','CRC',500+random()*20,
--     510+random()*20,'bccr' FROM generate_series(date '2025-12-01', date '2026-12-31', '1 day') d
--     ON CONFLICT DO NOTHING;
--   VACUUM ANALYZE;  UPDATE app_user SET main_currency='USD' WHERE email='u2@x.io';
-- then run with the default uid (u2 sees ~2400 CRC rows in March, all converted to USD).
\if :{?uid}
\else
\set uid 00000000-0000-0000-0000-000000000002
\endif
SET ROLE coincraft_app;
BEGIN; SELECT set_config('app.user_id', :'uid', true) \g /dev/null
EXPLAIN (ANALYZE, BUFFERS)
        SELECT e.id, e.account_id, e.kind, e.amount, e.currency, e.occurred_at, e.time_known,
               e.description, e.review_state, e.latitude, e.longitude, e.accuracy_m, e.fx_override,
               e.split_parent_id, p.id AS "pair_id?", e.foreign_category,
               e.created_by IS NOT DISTINCT FROM pw_uid() AS "by_me!",
               a.owner_id = pw_uid() AS "own!",
               (e.kind = 'transfer' AND p.id IS NULL) AS "one_sided!",
               oc.id AS "oc_id?", oc.name AS "oc_name?", oc.is_system AS "oc_system?",
               mc.id AS "mc_id?", mc.name AS "mc_name?",
               sc.id AS "sc_id?",
               COALESCE(NULLIF(u.display_name, ''), split_part(u.email, '@', 1)) AS "owner_name!",
               COALESCE(NULLIF(cu.display_name, ''), split_part(cu.email, '@', 1)) AS "creator_name?",
               me.main_currency AS "main_currency!"
        FROM entry e
        JOIN app_user me ON me.id = pw_uid()
        JOIN account a ON a.id = e.account_id
        JOIN app_user u ON u.id = a.owner_id
        LEFT JOIN app_user cu ON cu.id = e.created_by
        LEFT JOIN entry p ON p.id = e.transfer_pair_id
        LEFT JOIN category oc ON oc.id = e.category_id
        LEFT JOIN category mc ON a.owner_id <> pw_uid() AND mc.owner_id = pw_uid()
             AND NOT mc.is_system AND mc.kind = oc.kind
             AND lower(mc.name) = lower(CASE WHEN oc.is_system THEN e.foreign_category ELSE oc.name END)
        LEFT JOIN category sc ON sc.owner_id = pw_uid() AND sc.is_system
             AND sc.kind = CASE WHEN e.kind IN ('expense', 'income') THEN e.kind
                                WHEN e.amount < 0 THEN 'expense' ELSE 'income' END
        WHERE ('2026-03-01'::timestamptz IS NULL OR e.occurred_at >= '2026-03-01'::timestamptz)
          AND ('2026-04-01'::timestamptz IS NULL OR e.occurred_at < '2026-04-01'::timestamptz)
          AND (NULL::uuid IS NULL OR e.account_id = NULL::uuid)
          AND (NULL::uuid[] IS NULL OR e.id = ANY(NULL::uuid[]))
        ORDER BY e.occurred_at, e.id;
SELECT array_agg(id)::text AS ids FROM entry WHERE occurred_at >= '2026-03-01' AND occurred_at < '2026-04-01' \gset
EXPLAIN (ANALYZE, BUFFERS)
        SELECT DISTINCT split_parent_id AS "id!" FROM entry WHERE split_parent_id = ANY(:'ids'::uuid[]);
EXPLAIN (ANALYZE, BUFFERS)
        SELECT et.entry_id, t.id, t.name, t.owner_id = pw_uid() AS "own!",
               mt.id AS "mt_id?", mt.name AS "mt_name?"
        FROM entry_tag et
        JOIN tag t ON t.id = et.tag_id
        LEFT JOIN tag mt ON t.owner_id <> pw_uid() AND mt.owner_id = pw_uid()
             AND lower(mt.name) = lower(t.name)
        WHERE et.entry_id = ANY(:'ids'::uuid[])
        ORDER BY lower(t.name);
EXPLAIN (ANALYZE, BUFFERS)
        SELECT day, greatest(buy, sell) AS "hi!", least(buy, sell) AS "lo!" FROM fx_rate
        WHERE base = 'USD' AND quote = 'CRC' AND day <= '2026-03-31'::date
          AND day >= coalesce((SELECT max(day) FROM fx_rate
                               WHERE base = 'USD' AND quote = 'CRC' AND day <= '2026-02-28'::date), '2026-02-28'::date)
        ORDER BY day;
ROLLBACK;
