-- OAuth 2.1 for MCP clients (the Claude app's custom connector). Clients register themselves
-- (RFC 7591), so a client row belongs to nobody; everything a user granted does.
CREATE TABLE oauth_client (
    id            text PRIMARY KEY,
    name          text NOT NULL CHECK (length(name) BETWEEN 1 AND 100),
    redirect_uris text[] NOT NULL CHECK (cardinality(redirect_uris) BETWEEN 1 AND 5),
    created_at    timestamptz NOT NULL DEFAULT now(),
    last_used_at  timestamptz
);

-- One "connected app" of a user. Refresh tokens rotate; the previous hash stays to spot a replay.
CREATE TABLE oauth_grant (
    id                uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    user_id           uuid NOT NULL REFERENCES app_user ON DELETE CASCADE,
    client_id         text NOT NULL REFERENCES oauth_client ON DELETE CASCADE,
    scopes            text[] NOT NULL,
    refresh_hash      bytea NOT NULL UNIQUE,
    prev_refresh_hash bytea,
    created_at        timestamptz NOT NULL DEFAULT now(),
    last_used_at      timestamptz,
    expires_at        timestamptz NOT NULL
);
CREATE INDEX oauth_grant_user ON oauth_grant (user_id);

-- Authorization codes: single use (consumed by delete), 5 minutes, only the hash is stored.
CREATE TABLE oauth_code (
    code_hash      bytea PRIMARY KEY,
    user_id        uuid NOT NULL REFERENCES app_user ON DELETE CASCADE,
    client_id      text NOT NULL REFERENCES oauth_client ON DELETE CASCADE,
    redirect_uri   text NOT NULL,
    code_challenge text NOT NULL,
    scopes         text[] NOT NULL,
    resource       text,
    expires_at     timestamptz NOT NULL
);
CREATE INDEX oauth_code_user ON oauth_code (user_id);

ALTER TABLE oauth_grant ENABLE ROW LEVEL SECURITY;
ALTER TABLE oauth_grant FORCE ROW LEVEL SECURITY;
CREATE POLICY oauth_grant_owner ON oauth_grant FOR ALL
    USING (user_id = pw_uid()) WITH CHECK (user_id = pw_uid());
ALTER TABLE oauth_code ENABLE ROW LEVEL SECURITY;
ALTER TABLE oauth_code FORCE ROW LEVEL SECURITY;
CREATE POLICY oauth_code_owner ON oauth_code FOR ALL
    USING (user_id = pw_uid()) WITH CHECK (user_id = pw_uid());
REVOKE ALL ON oauth_client, oauth_grant, oauth_code FROM coincraft_app;
GRANT SELECT, INSERT, UPDATE, DELETE ON oauth_client, oauth_grant, oauth_code TO coincraft_app;

-- Access tokens are ordinary API tokens, so /mcp keeps one auth path; revoking the grant deletes them.
ALTER TABLE api_token ADD COLUMN grant_id uuid REFERENCES oauth_grant ON DELETE CASCADE;
CREATE INDEX api_token_grant ON api_token (grant_id);
