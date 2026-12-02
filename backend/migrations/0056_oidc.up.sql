ALTER TABLE app_user
    ALTER COLUMN password_hash DROP NOT NULL,
    ADD COLUMN oidc_issuer text,
    ADD COLUMN oidc_subject text,
    ADD CONSTRAINT app_user_oidc_pair CHECK ((oidc_issuer IS NULL) = (oidc_subject IS NULL)),
    ADD CONSTRAINT app_user_login_method CHECK (password_hash IS NOT NULL OR oidc_issuer IS NOT NULL),
    ADD UNIQUE (oidc_issuer, oidc_subject);

ALTER TABLE session ADD COLUMN oidc_verified_at timestamptz;

-- Authentication state is looked up before a session exists, like login_throttle.
CREATE TABLE oidc_flow (
    browser_hash bytea PRIMARY KEY,
    expires_at timestamptz NOT NULL DEFAULT now() + interval '10 minutes',
    payload text NOT NULL
);
CREATE INDEX oidc_flow_expiry ON oidc_flow (expires_at);
GRANT SELECT, INSERT, UPDATE, DELETE ON oidc_flow TO coincraft_app;
