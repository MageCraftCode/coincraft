-- M7 rename: the app roles become coincraft_app / coincraft_rls. Not ALTER ROLE RENAME: roles are
-- cluster-wide and parallel test databases re-run 0003/0005, which recreate pwallet_*. So create
-- the new roles (tolerating a racing creator), give them exactly what pwallet_* hold in THIS
-- database (read from the catalog, so nothing is hand-listed), then strip pwallet_*.
DO $$
BEGIN
    CREATE ROLE coincraft_app LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOBYPASSRLS;
EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL;
END $$;
DO $$
BEGIN
    CREATE ROLE coincraft_rls NOLOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION BYPASSRLS;
EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL;
END $$;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'coincraft_app'
               AND (rolsuper OR rolbypassrls OR rolreplication OR rolcreaterole OR rolcreatedb))
       OR EXISTS (SELECT 1 FROM pg_auth_members m JOIN pg_roles r ON r.oid = m.member
                  WHERE r.rolname = 'coincraft_app') THEN
        RAISE EXCEPTION 'role coincraft_app must not be SUPERUSER, BYPASSRLS, REPLICATION or a member of any role';
    END IF;
    IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'coincraft_rls' AND rolbypassrls
                   AND NOT (rolsuper OR rolcanlogin OR rolcreaterole OR rolcreatedb
                            OR rolreplication))
       OR EXISTS (SELECT 1 FROM pg_auth_members m JOIN pg_roles r ON r.oid = m.member
                  WHERE r.rolname = 'coincraft_rls')
       OR EXISTS (SELECT 1 FROM pg_auth_members m JOIN pg_roles r ON r.oid = m.roleid
                  WHERE r.rolname = 'coincraft_rls') THEN
        RAISE EXCEPTION 'role coincraft_rls must be NOLOGIN BYPASSRLS with no other attribute or membership';
    END IF;
END $$;

-- Helper functions change owner first; their ACL entries follow the owner.
DO $$
DECLARE f regprocedure;
BEGIN
    FOR f IN SELECT oid::regprocedure FROM pg_proc
             WHERE pronamespace = 'public'::regnamespace AND proowner = 'pwallet_rls'::regrole
    LOOP
        EXECUTE format('ALTER FUNCTION %s OWNER TO coincraft_rls', f);
    END LOOP;
END $$;

-- Copy every grant pwallet_* hold on public relations and functions.
DO $$
DECLARE g record;
BEGIN
    FOR g IN
        SELECT format('GRANT %s ON %s %s TO %I', a.privilege_type,
                      CASE c.relkind WHEN 'S' THEN 'SEQUENCE' ELSE 'TABLE' END,
                      c.oid::regclass, CASE a.grantee WHEN 'pwallet_app'::regrole
                                        THEN 'coincraft_app' ELSE 'coincraft_rls' END) AS stmt
        FROM pg_class c, aclexplode(c.relacl) a
        WHERE c.relnamespace = 'public'::regnamespace
          AND a.grantee IN ('pwallet_app'::regrole, 'pwallet_rls'::regrole)
        UNION ALL
        SELECT format('GRANT EXECUTE ON FUNCTION %s TO %I', p.oid::regprocedure,
                      CASE a.grantee WHEN 'pwallet_app'::regrole
                                     THEN 'coincraft_app' ELSE 'coincraft_rls' END)
        FROM pg_proc p, aclexplode(p.proacl) a
        WHERE p.pronamespace = 'public'::regnamespace
          AND a.grantee IN ('pwallet_app'::regrole, 'pwallet_rls'::regrole)
    LOOP
        EXECUTE g.stmt;
    END LOOP;
END $$;

GRANT USAGE ON SCHEMA public TO coincraft_app, coincraft_rls;
ALTER DEFAULT PRIVILEGES IN SCHEMA public GRANT SELECT, INSERT, UPDATE, DELETE ON TABLES TO coincraft_app;
ALTER DEFAULT PRIVILEGES IN SCHEMA public GRANT USAGE, SELECT ON SEQUENCES TO coincraft_app;

-- Old roles stay in the cluster (other databases), but hold nothing here.
ALTER DEFAULT PRIVILEGES IN SCHEMA public REVOKE SELECT, INSERT, UPDATE, DELETE ON TABLES FROM pwallet_app;
ALTER DEFAULT PRIVILEGES IN SCHEMA public REVOKE USAGE, SELECT ON SEQUENCES FROM pwallet_app;
REVOKE ALL ON ALL TABLES IN SCHEMA public FROM pwallet_app, pwallet_rls;
REVOKE ALL ON ALL SEQUENCES IN SCHEMA public FROM pwallet_app, pwallet_rls;
REVOKE ALL ON ALL FUNCTIONS IN SCHEMA public FROM pwallet_app, pwallet_rls;
REVOKE USAGE ON SCHEMA public FROM pwallet_app, pwallet_rls;
