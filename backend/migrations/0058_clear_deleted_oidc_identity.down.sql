-- Roll back to the privileges after 0057: the table got full DML from the default privileges of 0014, not from an explicit grant.
DROP FUNCTION oidc_clear_deleted_identity(text, text);
GRANT UPDATE, DELETE ON oidc_deleted_identity TO coincraft_app;
