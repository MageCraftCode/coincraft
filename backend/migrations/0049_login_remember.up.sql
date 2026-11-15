-- "Stay signed in": a remembered session lives 30 days idle / 90 absolute instead of 7 / 30.
ALTER TABLE session ADD COLUMN remember boolean NOT NULL DEFAULT false;

-- Browsers that skip the two-factor prompt at sign-in; only the token's hash is stored.
CREATE TABLE trusted_device (
    id           uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    user_id      uuid NOT NULL REFERENCES app_user ON DELETE CASCADE,
    token_hash   bytea NOT NULL UNIQUE,
    user_agent   text NOT NULL DEFAULT '',
    created_at   timestamptz NOT NULL DEFAULT now(),
    last_used_at timestamptz,
    expires_at   timestamptz NOT NULL
);
CREATE INDEX trusted_device_user ON trusted_device (user_id);

ALTER TABLE trusted_device ENABLE ROW LEVEL SECURITY;
ALTER TABLE trusted_device FORCE ROW LEVEL SECURITY;
CREATE POLICY trusted_device_owner ON trusted_device FOR ALL
    USING (user_id = pw_uid()) WITH CHECK (user_id = pw_uid());
REVOKE ALL ON trusted_device FROM coincraft_app;
GRANT SELECT, INSERT, UPDATE, DELETE ON trusted_device TO coincraft_app;
