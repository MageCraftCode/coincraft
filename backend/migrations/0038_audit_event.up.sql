-- Audit log. Append-only for the app role (no UPDATE/DELETE grant); only admins read it, through
-- pw_is_admin() (0024), which answers for the caller's own pw_uid() like every pw_ helper. The user columns
-- go NULL when the user is deleted (the row stays); detail never holds secrets or amounts.
CREATE TABLE audit_event (
    id              bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    at              timestamptz NOT NULL DEFAULT now(),
    actor_user_id   uuid REFERENCES app_user ON DELETE SET NULL,
    subject_user_id uuid REFERENCES app_user ON DELETE SET NULL,
    kind            text NOT NULL CHECK (kind ~ '^[a-z_]{1,40}$'),
    ip              inet,
    detail          jsonb NOT NULL DEFAULT '{}' CHECK (jsonb_typeof(detail) = 'object' AND pg_column_size(detail) <= 1024),
    -- Peppered digest of the typed email of a failed sign-in with an unknown address (never the address).
    email_hash      bytea CHECK (length(email_hash) = 32)
);
CREATE INDEX audit_event_at ON audit_event (at DESC, id DESC);
CREATE INDEX audit_event_actor ON audit_event (actor_user_id, at DESC);
CREATE INDEX audit_event_subject ON audit_event (subject_user_id, at DESC);
CREATE INDEX audit_event_kind ON audit_event (kind, at DESC);

ALTER TABLE audit_event ENABLE ROW LEVEL SECURITY;
ALTER TABLE audit_event FORCE ROW LEVEL SECURITY;
-- Anyone may append (a failed sign-in has no user yet); only an admin's own transaction reads.
CREATE POLICY audit_event_insert ON audit_event FOR INSERT WITH CHECK (true);
CREATE POLICY audit_event_read ON audit_event FOR SELECT USING (pw_is_admin());
REVOKE UPDATE, DELETE, TRUNCATE ON audit_event FROM coincraft_app;

-- Retention: the daily tick drops rows older than 12 months. Same shape as pw_sweep_exports (0018):
-- the app role cannot DELETE, so the one delete goes through this function.
GRANT SELECT, DELETE ON audit_event TO coincraft_rls;
CREATE FUNCTION pw_audit_prune() RETURNS bigint
LANGUAGE sql VOLATILE SECURITY DEFINER SET search_path = public, pg_temp AS $$
    WITH d AS (DELETE FROM audit_event WHERE at < now() - interval '12 months' RETURNING 1)
    SELECT count(*) FROM d
$$;
ALTER FUNCTION pw_audit_prune() OWNER TO coincraft_rls;
REVOKE ALL ON FUNCTION pw_audit_prune() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION pw_audit_prune() TO coincraft_app;
