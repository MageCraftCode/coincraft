ALTER TABLE budget DROP CONSTRAINT budget_period_shape;
ALTER TABLE budget DROP COLUMN months, DROP COLUMN range_to, DROP COLUMN range_from, DROP COLUMN period_kind;
