-- How many days around an occurrence's date a bank-imported movement may fall and still fulfil it.
ALTER TABLE recurrence_rule
    ADD COLUMN match_days smallint NOT NULL DEFAULT 3 CHECK (match_days BETWEEN 0 AND 15);
