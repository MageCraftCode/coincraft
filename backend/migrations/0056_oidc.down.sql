-- This intentionally fails while any provisioned account still needs OIDC.
ALTER TABLE app_user ALTER COLUMN password_hash SET NOT NULL;
ALTER TABLE app_user
    DROP CONSTRAINT app_user_login_method,
    DROP CONSTRAINT app_user_oidc_pair,
    DROP COLUMN oidc_subject,
    DROP COLUMN oidc_issuer;
ALTER TABLE session DROP COLUMN oidc_verified_at;
DROP TABLE oidc_flow;
