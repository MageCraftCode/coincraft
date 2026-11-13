DELETE FROM source_ref WHERE kind IN ('budget','rule');
UPDATE import_run SET stage = 'entries' WHERE stage = 'budgets';
ALTER TABLE import_run DROP CONSTRAINT import_run_stage_check,
    ADD CONSTRAINT import_run_stage_check CHECK (stage IN ('accounts','categories','tags','entries','report','done'));
ALTER TABLE source_ref DROP CONSTRAINT source_ref_kind_check,
    ADD CONSTRAINT source_ref_kind_check CHECK (kind IN ('account','category','tag','entry'));
