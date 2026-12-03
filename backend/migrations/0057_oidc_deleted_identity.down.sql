DROP TRIGGER remember_deleted_oidc ON app_user;
DROP FUNCTION pw_remember_deleted_oidc();
DROP FUNCTION pw_oidc_identity_hash(text, text);
DROP TABLE oidc_deleted_identity;
