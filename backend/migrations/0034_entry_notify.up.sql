-- "Avisar cada movimiento": per-user opt-in (off for everyone until they turn it on).
ALTER TABLE app_user ADD COLUMN notify_entries boolean NOT NULL DEFAULT false;

ALTER TABLE notification DROP CONSTRAINT notification_kind_check,
    ADD CONSTRAINT notification_kind_check CHECK (kind IN
        ('reminder','account_below_limit','job_paused','report_ready','fx_failing','recurring_created','budget_80','budget_100','mail_paused','password_reset','email_changed','entry_created'));

-- Who gets told about an entry in `acc`: owner and sharees that opted in. An editor cannot list
-- other users' shares under RLS, so this answers for any caller who can read the account itself.
CREATE FUNCTION pw_entry_watchers(acc uuid) RETURNS SETOF uuid
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = public, pg_temp AS $$
    SELECT u.id FROM app_user u
    WHERE u.notify_entries AND NOT u.disabled AND pw_account_access(acc) IS NOT NULL
      AND (u.id = (SELECT a.owner_id FROM account a WHERE a.id = acc)
           OR EXISTS (SELECT 1 FROM account_share s WHERE s.account_id = acc AND s.user_id = u.id))
$$;
ALTER FUNCTION pw_entry_watchers(uuid) OWNER TO coincraft_rls;
REVOKE ALL ON FUNCTION pw_entry_watchers(uuid) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION pw_entry_watchers(uuid) TO coincraft_app;
