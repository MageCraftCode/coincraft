-- Budget periods (issue #28): a budget repeats every month (all existing rows), applies to a date range,
-- or to chosen financial months. Same table, same owner-only policy and budget_share path; only columns
-- and CHECKs are added, so scoping and RLS are untouched.
ALTER TABLE budget
    ADD COLUMN period_kind text NOT NULL DEFAULT 'every' CHECK (period_kind IN ('every', 'range', 'months')),
    ADD COLUMN range_from  date,
    ADD COLUMN range_to    date,
    -- sorted, distinct 'YYYY-MM' labels of financial months (the app validates the format)
    ADD COLUMN months      text[];
ALTER TABLE budget ADD CONSTRAINT budget_period_shape CHECK (
    (period_kind = 'every' AND range_from IS NULL AND range_to IS NULL AND months IS NULL)
    OR (period_kind = 'range' AND range_from IS NOT NULL AND range_to IS NOT NULL
        AND range_from <= range_to AND months IS NULL AND NOT carry
        -- the years the app accepts; wider ones break the local-midnight maths
        AND range_from >= DATE '2000-01-01' AND range_to <= DATE '2100-12-31')
    OR (period_kind = 'months' AND range_from IS NULL AND range_to IS NULL
        AND months IS NOT NULL AND cardinality(months) BETWEEN 1 AND 24)
);
