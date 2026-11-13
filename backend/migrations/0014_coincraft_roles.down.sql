-- Back to pwallet_* (mirror of up; 0003/0005 created them); coincraft_* stay in the cluster.
-- Helper functions change owner first; their ACL entries follow the owner.
DO $$
DECLARE f regprocedure;
BEGIN
    FOR f IN SELECT oid::regprocedure FROM pg_proc
             WHERE pronamespace = 'public'::regnamespace AND proowner = 'coincraft_rls'::regrole
    LOOP
        EXECUTE format('ALTER FUNCTION %s OWNER TO pwallet_rls', f);
    END LOOP;
END $$;

-- Copy every grant coincraft_* hold on public relations and functions.
DO $$
DECLARE g record;
BEGIN
    FOR g IN
        SELECT format('GRANT %s ON %s %s TO %I', a.privilege_type,
                      CASE c.relkind WHEN 'S' THEN 'SEQUENCE' ELSE 'TABLE' END,
                      c.oid::regclass, CASE a.grantee WHEN 'coincraft_app'::regrole
                                        THEN 'pwallet_app' ELSE 'pwallet_rls' END) AS stmt
        FROM pg_class c, aclexplode(c.relacl) a
        WHERE c.relnamespace = 'public'::regnamespace
          AND a.grantee IN ('coincraft_app'::regrole, 'coincraft_rls'::regrole)
        UNION ALL
        SELECT format('GRANT EXECUTE ON FUNCTION %s TO %I', p.oid::regprocedure,
                      CASE a.grantee WHEN 'coincraft_app'::regrole
                                     THEN 'pwallet_app' ELSE 'pwallet_rls' END)
        FROM pg_proc p, aclexplode(p.proacl) a
        WHERE p.pronamespace = 'public'::regnamespace
          AND a.grantee IN ('coincraft_app'::regrole, 'coincraft_rls'::regrole)
    LOOP
        EXECUTE g.stmt;
    END LOOP;
END $$;

GRANT USAGE ON SCHEMA public TO pwallet_app, pwallet_rls;
ALTER DEFAULT PRIVILEGES IN SCHEMA public GRANT SELECT, INSERT, UPDATE, DELETE ON TABLES TO pwallet_app;
ALTER DEFAULT PRIVILEGES IN SCHEMA public GRANT USAGE, SELECT ON SEQUENCES TO pwallet_app;

-- Strip the coincraft roles here.
ALTER DEFAULT PRIVILEGES IN SCHEMA public REVOKE SELECT, INSERT, UPDATE, DELETE ON TABLES FROM coincraft_app;
ALTER DEFAULT PRIVILEGES IN SCHEMA public REVOKE USAGE, SELECT ON SEQUENCES FROM coincraft_app;
REVOKE ALL ON ALL TABLES IN SCHEMA public FROM coincraft_app, coincraft_rls;
REVOKE ALL ON ALL SEQUENCES IN SCHEMA public FROM coincraft_app, coincraft_rls;
REVOKE ALL ON ALL FUNCTIONS IN SCHEMA public FROM coincraft_app, coincraft_rls;
REVOKE USAGE ON SCHEMA public FROM coincraft_app, coincraft_rls;
