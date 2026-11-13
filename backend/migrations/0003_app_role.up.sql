-- Runtime role. LOGIN but no superuser / BYPASSRLS, so row-level security applies to it.
-- The password is set outside migrations (`just migrate` in dev, a deploy secret in prod).
-- Roles are cluster-wide and test databases migrate in parallel, so tolerate a racing creator.
DO $$
BEGIN
    CREATE ROLE pwallet_app LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOBYPASSRLS;
EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL;
END $$;

GRANT USAGE ON SCHEMA public TO pwallet_app;
GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA public TO pwallet_app;
GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA public TO pwallet_app;
-- The app never touches migration bookkeeping.
REVOKE ALL ON _sqlx_migrations FROM pwallet_app;
-- Tables created by later migrations (run by this same owner) are granted automatically.
ALTER DEFAULT PRIVILEGES IN SCHEMA public GRANT SELECT, INSERT, UPDATE, DELETE ON TABLES TO pwallet_app;
ALTER DEFAULT PRIVILEGES IN SCHEMA public GRANT USAGE, SELECT ON SEQUENCES TO pwallet_app;
