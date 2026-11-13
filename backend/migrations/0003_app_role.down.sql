-- The role is shared by every database in the cluster, so it is not dropped.
ALTER DEFAULT PRIVILEGES IN SCHEMA public REVOKE SELECT, INSERT, UPDATE, DELETE ON TABLES FROM pwallet_app;
ALTER DEFAULT PRIVILEGES IN SCHEMA public REVOKE USAGE, SELECT ON SEQUENCES FROM pwallet_app;
REVOKE ALL ON ALL TABLES IN SCHEMA public FROM pwallet_app;
REVOKE ALL ON ALL SEQUENCES IN SCHEMA public FROM pwallet_app;
REVOKE USAGE ON SCHEMA public FROM pwallet_app;
