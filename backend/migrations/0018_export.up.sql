-- M10: generated export files (the bytes live on disk at <attachment_dir>/exports/<id>).
-- Owner-only: no share ever reaches an export.
CREATE TABLE export (
    id         uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    owner_id   uuid NOT NULL REFERENCES app_user ON DELETE CASCADE,
    filename   text NOT NULL,
    format     text NOT NULL CHECK (format IN ('csv','xlsx','zip')),
    size       bigint NOT NULL,
    row_count  int NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX export_owner_created ON export (owner_id, created_at DESC);

ALTER TABLE export ENABLE ROW LEVEL SECURITY;
ALTER TABLE export FORCE ROW LEVEL SECURITY;
CREATE POLICY export_owner ON export FOR ALL
    USING (owner_id = pw_uid()) WITH CHECK (owner_id = pw_uid());
-- Rows never change: no UPDATE grant (default privileges would add one).
REVOKE ALL ON export FROM coincraft_app;
GRANT SELECT, INSERT, DELETE ON export TO coincraft_app;

-- The daily sweep has no user: it deletes rows older than 30 days across owners and returns
-- their ids so the files can go too (ids only, nothing else).
GRANT SELECT, DELETE ON export TO coincraft_rls;
CREATE FUNCTION pw_sweep_exports() RETURNS SETOF uuid
LANGUAGE sql VOLATILE SECURITY DEFINER SET search_path = public, pg_temp AS $$
    DELETE FROM export WHERE created_at < now() - interval '30 days' RETURNING id
$$;
ALTER FUNCTION pw_sweep_exports() OWNER TO coincraft_rls;
REVOKE ALL ON FUNCTION pw_sweep_exports() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION pw_sweep_exports() TO coincraft_app;
