DELETE FROM account_map WHERE currency NOT IN ('CRC','USD','EUR');
ALTER TABLE account_map DROP CONSTRAINT account_map_currency_check;
ALTER TABLE account_map ADD CONSTRAINT account_map_currency_check CHECK (currency IN ('CRC','USD','EUR'));
ALTER TABLE entry
    DROP CONSTRAINT entry_original_fmt,
    DROP CONSTRAINT entry_original_pair,
    DROP COLUMN original_currency,
    DROP COLUMN original_amount;
