-- Keep the trigger's INSERT and the application's SELECT privileges.
REVOKE UPDATE, DELETE ON oidc_deleted_identity FROM coincraft_app;

-- The operator CLI can remove one exact digest without a table-level DELETE grant.
CREATE FUNCTION oidc_clear_deleted_identity(issuer text, subject text) RETURNS boolean
LANGUAGE sql STRICT SECURITY DEFINER SET search_path = pg_catalog
AS $$
    WITH removed AS (
        DELETE FROM public.oidc_deleted_identity
        WHERE identity_hash = public.oidc_identity_hash(issuer, subject)
        RETURNING 1
    )
    SELECT EXISTS (SELECT 1 FROM removed)
$$;

REVOKE ALL ON FUNCTION oidc_clear_deleted_identity(text, text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION oidc_clear_deleted_identity(text, text) TO coincraft_app;
