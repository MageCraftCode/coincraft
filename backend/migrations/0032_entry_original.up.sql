-- A card purchase made in a currency the account is not in: what the mail charged, kept next to the amount the
-- user confirmed in the account's currency. Both or neither. RLS is the entry policies (same row).
ALTER TABLE entry
    ADD COLUMN original_amount NUMERIC(19,4),
    ADD COLUMN original_currency TEXT,
    ADD CONSTRAINT entry_original_pair CHECK ((original_amount IS NULL) = (original_currency IS NULL)),
    ADD CONSTRAINT entry_original_fmt CHECK (original_amount IS NULL OR (original_amount > 0 AND original_currency ~ '^[A-Z]{3}$'));

-- A hint can be in any currency the bank charges (e.g. GBP), mapped to an account in another one.
ALTER TABLE account_map DROP CONSTRAINT account_map_currency_check;
ALTER TABLE account_map ADD CONSTRAINT account_map_currency_check CHECK (currency ~ '^[A-Z]{3}$');
