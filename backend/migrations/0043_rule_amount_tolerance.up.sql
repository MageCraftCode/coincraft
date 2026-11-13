-- How far (absolute, in the rule's currency) a bank-imported amount may be from the occurrence's and still
-- fulfil it. NULL = no limit.
ALTER TABLE recurrence_rule
    ADD COLUMN amount_tolerance NUMERIC(19,4) CHECK (amount_tolerance >= 0);
