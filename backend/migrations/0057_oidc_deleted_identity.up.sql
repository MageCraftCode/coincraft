-- Auth lookups happen before a local user exists. Keep only the identity digest after deletion.
CREATE TABLE oidc_deleted_identity (identity_hash bytea PRIMARY KEY);
GRANT SELECT, INSERT ON oidc_deleted_identity TO coincraft_app;

CREATE FUNCTION oidc_identity_hash(issuer text, subject text) RETURNS bytea
LANGUAGE sql IMMUTABLE STRICT SET search_path = pg_catalog
AS $$ SELECT sha256(convert_to(issuer, 'UTF8') || decode('00', 'hex') || convert_to(subject, 'UTF8')) $$;

CREATE FUNCTION oidc_remember_deleted_identity() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, public
AS $$
BEGIN
    INSERT INTO public.oidc_deleted_identity (identity_hash)
    VALUES (public.oidc_identity_hash(OLD.oidc_issuer, OLD.oidc_subject))
    ON CONFLICT DO NOTHING;
    RETURN OLD;
END;
$$;

CREATE TRIGGER remember_deleted_oidc AFTER DELETE ON app_user
FOR EACH ROW WHEN (OLD.oidc_issuer IS NOT NULL) EXECUTE FUNCTION oidc_remember_deleted_identity();
