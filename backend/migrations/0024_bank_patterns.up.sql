-- M11e: bank patterns generated with an LLM, the per-user provider choice and the admin's OpenAI-compatible
-- endpoint. The API keys live in `secret` (kind llm_api_key; owner NULL = the instance endpoint's key).

CREATE FUNCTION pw_is_admin() RETURNS boolean
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = public, pg_temp AS $$
    SELECT coalesce((SELECT u.is_admin AND NOT u.disabled FROM app_user u WHERE u.id = pw_uid()), false)
$$;
ALTER FUNCTION pw_is_admin() OWNER TO coincraft_rls;
REVOKE ALL ON FUNCTION pw_is_admin() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION pw_is_admin() TO coincraft_app;

-- `shared` = applies to every user of the instance. A non-admin's pattern stays private (shared = false) until an
-- admin shares it: otherwise one user could hide or hijack everyone's mail from a bank. created_by is NULL after
-- its user is deleted (a shared pattern outlives them).
CREATE TABLE bank_pattern (
    id         uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    domain     text NOT NULL CHECK (length(domain) BETWEEN 3 AND 253),
    pattern    jsonb NOT NULL,
    created_by uuid REFERENCES app_user ON DELETE SET NULL,
    shared     boolean NOT NULL DEFAULT false,
    disabled   boolean NOT NULL DEFAULT false,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX bank_pattern_creator ON bank_pattern (created_by);

ALTER TABLE bank_pattern ENABLE ROW LEVEL SECURITY;
ALTER TABLE bank_pattern FORCE ROW LEVEL SECURITY;
-- An admin also reads private patterns (to share them); the job filters to shared + own itself.
CREATE POLICY bank_pattern_read ON bank_pattern FOR SELECT
    USING (shared OR created_by = pw_uid() OR pw_is_admin());
CREATE POLICY bank_pattern_insert ON bank_pattern FOR INSERT
    WITH CHECK (created_by = pw_uid() AND (NOT shared OR pw_is_admin()));
-- A non-admin manages only their own private patterns; an admin manages all.
CREATE POLICY bank_pattern_update ON bank_pattern FOR UPDATE
    USING ((created_by = pw_uid() AND NOT shared) OR pw_is_admin())
    WITH CHECK ((created_by = pw_uid() AND NOT shared) OR pw_is_admin());
CREATE POLICY bank_pattern_delete ON bank_pattern FOR DELETE
    USING ((created_by = pw_uid() AND NOT shared) OR pw_is_admin());

CREATE TABLE llm_user (
    owner_id uuid PRIMARY KEY REFERENCES app_user ON DELETE CASCADE,
    provider text NOT NULL CHECK (provider IN ('anthropic', 'openai', 'compatible'))
);
ALTER TABLE llm_user ENABLE ROW LEVEL SECURITY;
ALTER TABLE llm_user FORCE ROW LEVEL SECURITY;
CREATE POLICY llm_user_owner ON llm_user FOR ALL
    USING (owner_id = pw_uid()) WITH CHECK (owner_id = pw_uid());

-- The one instance endpoint: everyone signed in reads it (provider resolution), only an admin writes.
CREATE TABLE llm_endpoint (
    singleton  boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    base_url   text NOT NULL CHECK (length(base_url) BETWEEN 8 AND 500),
    model      text NOT NULL CHECK (length(model) BETWEEN 1 AND 100),
    updated_at timestamptz NOT NULL DEFAULT now()
);
ALTER TABLE llm_endpoint ENABLE ROW LEVEL SECURITY;
ALTER TABLE llm_endpoint FORCE ROW LEVEL SECURITY;
CREATE POLICY llm_endpoint_read ON llm_endpoint FOR SELECT USING (pw_uid() IS NOT NULL);
CREATE POLICY llm_endpoint_write ON llm_endpoint FOR ALL
    USING (pw_is_admin()) WITH CHECK (pw_is_admin());

REVOKE ALL ON bank_pattern, llm_user, llm_endpoint FROM coincraft_app;
GRANT SELECT, INSERT, UPDATE, DELETE ON bank_pattern, llm_user, llm_endpoint TO coincraft_app;
