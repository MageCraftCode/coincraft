# migrations (sqlx)

- Create with `sqlx migrate add -r <name>` from `backend/` (reversible pair).
- Forward-only in practice: never edit a migration that has been applied anywhere; add a new one.
- Money columns `NUMERIC(19,4)`; timestamps `TIMESTAMPTZ`; ids `BIGINT GENERATED ALWAYS AS IDENTITY` or `UUID`.
- Every table holding user data: `owner_id` (or a parent FK to one) + `ENABLE`/`FORCE ROW LEVEL
  SECURITY` + policies built on `pw_uid()` / `pw_account_access()` / `pw_can_write()`, in the
  migration that creates it. `db::tests::rls_guard` lists the only tables allowed without RLS.
- New SQL helper functions used by policies are `SECURITY DEFINER SET search_path = public,
  pg_temp`, answer only for `pw_uid()`, and get `REVOKE … FROM PUBLIC` + `GRANT EXECUTE … TO
  coincraft_app`. They are owned by `coincraft_rls` (NOLOGIN, BYPASSRLS, SELECT-only
  grants; 0005): `ALTER FUNCTION … OWNER TO coincraft_rls` and grant it what the function reads.
- An `INSERT … RETURNING` must pass the table's SELECT policy on the new row *before* it is
  stored: a helper that looks the row up by id can't see it, so match `owner_id = pw_uid()` first.
- The app's DB role is not superuser and has no BYPASSRLS.
- Exception: `pw_entry_watchers(acc)` (0034) returns the ids of every opted-in user who can read `acc`, not only the caller. It is gated on the caller's own access to `acc` and only the entry-alert code calls it; never expose its result.
- Exception: `pw_admin_transfer_accounts(src, dst, accts)` (0039) writes across owners, which RLS cannot express, so `coincraft_rls` (BYPASSRLS, owner of every pw_ function) holds exactly these write grants besides its SELECTs: `UPDATE(owner_id)` on account, `DELETE` on account_share and account_map, `INSERT` on tag, `INSERT, DELETE` on entry_tag, `UPDATE(category_id)` on entry, `UPDATE(category_id, tag_ids)` on recurrence_rule (plus the older `INSERT` on category and `DELETE` on export and audit_event). The function is only callable as `coincraft_app` and refuses unless `pw_is_admin()` (the caller's own `pw_uid()` is an active admin). Every other pw_ function inherits those powers, so none may build SQL from input or write; `db::tests::coincraft_rls_write_grants_are_exactly_the_documented_ones` fails on any new grant, and adding one needs an entry here.
