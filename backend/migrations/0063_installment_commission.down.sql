ALTER TABLE installment_plan
    DROP CONSTRAINT installment_commission_valid,
    DROP COLUMN commission_amount,
    DROP COLUMN commission_upfront,
    DROP COLUMN commission_percent,
    DROP COLUMN commission_input;
