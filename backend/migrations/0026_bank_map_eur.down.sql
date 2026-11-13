DELETE FROM account_map WHERE currency = 'EUR';
ALTER TABLE account_map DROP CONSTRAINT account_map_currency_check;
ALTER TABLE account_map ADD CONSTRAINT account_map_currency_check CHECK (currency IN ('CRC','USD'));
