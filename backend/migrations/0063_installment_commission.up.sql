-- The purchase price is exactly total minus commission_amount, including for existing plans.
ALTER TABLE installment_plan
    ADD COLUMN commission_input numeric(19,4) NOT NULL DEFAULT 0 CHECK (commission_input >= 0),
    ADD COLUMN commission_percent boolean NOT NULL DEFAULT false,
    ADD COLUMN commission_upfront boolean NOT NULL DEFAULT false,
    ADD COLUMN commission_amount numeric(19,4) NOT NULL DEFAULT 0,
    ADD CONSTRAINT installment_commission_valid CHECK (
        commission_amount >= 0 AND commission_amount < total
        AND (commission_percent OR commission_input = commission_amount)
    );
