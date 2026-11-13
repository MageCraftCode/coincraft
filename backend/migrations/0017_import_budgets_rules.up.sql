-- Importing budgets and recurring rules: their source ids map like the other kinds, and the run
-- gets a stage of its own.
ALTER TABLE source_ref DROP CONSTRAINT source_ref_kind_check,
    ADD CONSTRAINT source_ref_kind_check CHECK (kind IN ('account','category','tag','entry','budget','rule'));
ALTER TABLE import_run DROP CONSTRAINT import_run_stage_check,
    ADD CONSTRAINT import_run_stage_check CHECK (stage IN ('accounts','categories','tags','entries','budgets','report','done'));
