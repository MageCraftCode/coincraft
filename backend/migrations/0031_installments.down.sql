ALTER TABLE entry
    DROP CONSTRAINT entry_installment_has_no,
    DROP CONSTRAINT entry_installment_no,
    DROP CONSTRAINT entry_installment_fk,
    DROP COLUMN installment_no,
    DROP COLUMN installment_plan_id;
DROP TABLE installment_plan;
