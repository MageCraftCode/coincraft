-- M5 external import: source id -> local id mapping, and per-user run state. Owner-only.
-- source_ref.local_id is polymorphic (account, category, tag or entry by `kind`), so it has
-- no FK; readers join the target with owner_id = pw_uid() and treat a miss as deleted locally.
CREATE TABLE source_ref (
    owner_id  uuid NOT NULL REFERENCES app_user ON DELETE CASCADE,
    kind      text NOT NULL CHECK (kind IN ('account','category','tag','entry')),
    source_id text NOT NULL CHECK (length(source_id) BETWEEN 1 AND 100),
    local_id  uuid NOT NULL,
    PRIMARY KEY (owner_id, kind, source_id)
);
CREATE INDEX source_ref_local ON source_ref (owner_id, kind, local_id);

CREATE TABLE import_run (
    id          uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    owner_id    uuid NOT NULL REFERENCES app_user ON DELETE CASCADE,
    status      text NOT NULL DEFAULT 'running' CHECK (status IN ('running','done','failed','paused')),
    stage       text NOT NULL DEFAULT 'accounts'
                CHECK (stage IN ('accounts','categories','tags','entries','report','done')),
    error       text CHECK (error ~ '^[a-z_]{1,40}$'),
    counts      jsonb NOT NULL DEFAULT '{}',
    report      jsonb,
    started_at  timestamptz NOT NULL DEFAULT now(),
    updated_at  timestamptz NOT NULL DEFAULT now(),
    finished_at timestamptz
);
CREATE UNIQUE INDEX import_run_one_running ON import_run (owner_id) WHERE status = 'running';
CREATE INDEX import_run_owner ON import_run (owner_id, started_at DESC);

ALTER TABLE source_ref ENABLE ROW LEVEL SECURITY;
ALTER TABLE source_ref FORCE ROW LEVEL SECURITY;
CREATE POLICY source_ref_owner ON source_ref FOR ALL
    USING (owner_id = pw_uid()) WITH CHECK (owner_id = pw_uid());
ALTER TABLE import_run ENABLE ROW LEVEL SECURITY;
ALTER TABLE import_run FORCE ROW LEVEL SECURITY;
CREATE POLICY import_run_owner ON import_run FOR ALL
    USING (owner_id = pw_uid()) WITH CHECK (owner_id = pw_uid());

REVOKE ALL ON source_ref, import_run FROM pwallet_app;
GRANT SELECT, INSERT, UPDATE, DELETE ON source_ref TO pwallet_app;
GRANT SELECT, INSERT, UPDATE ON import_run TO pwallet_app;
