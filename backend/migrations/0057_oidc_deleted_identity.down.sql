DROP TRIGGER remember_deleted_oidc ON app_user;
DROP FUNCTION oidc_remember_deleted_identity();
DROP FUNCTION oidc_identity_hash(text, text);
DROP TABLE oidc_deleted_identity;
