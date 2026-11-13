-- EUR joins CRC and USD: accounts and default currencies may be EUR, and pw_convert converts
-- EUR↔CRC with the day's EUR/CRC rate (same rule as USD; money::convert is the Rust twin).
ALTER TABLE app_user DROP CONSTRAINT main_currency_supported;
ALTER TABLE app_user ADD CONSTRAINT main_currency_supported CHECK (main_currency IN ('CRC', 'USD', 'EUR'));
ALTER TABLE account DROP CONSTRAINT account_currency_supported;
ALTER TABLE account ADD CONSTRAINT account_currency_supported CHECK (currency IN ('CRC', 'USD', 'EUR'));

CREATE OR REPLACE FUNCTION pw_convert(amount numeric, cur text, target text, at timestamptz, override numeric)
RETURNS numeric
LANGUAGE plpgsql STABLE SECURITY INVOKER SET search_path = public, pg_temp AS $$
DECLARE hi numeric; lo numeric; foreign_cur text;
BEGIN
    IF cur = target THEN
        RETURN amount;
    END IF;
    foreign_cur := CASE WHEN cur = 'CRC' THEN target ELSE cur END;
    IF NOT (cur = 'CRC' OR target = 'CRC') OR foreign_cur NOT IN ('USD', 'EUR') THEN
        RETURN NULL;
    END IF;
    IF override IS NULL THEN
        SELECT greatest(f.buy, f.sell), least(f.buy, f.sell) INTO hi, lo FROM fx_rate f
        WHERE f.base = foreign_cur AND f.quote = 'CRC' AND f.day <= (at AT TIME ZONE 'America/Costa_Rica')::date
        ORDER BY f.day DESC LIMIT 1;
    END IF;
    IF target = 'CRC' THEN
        RETURN round(amount * coalesce(override, hi), 4);
    END IF;
    RETURN round(amount / coalesce(override, lo), 4);
END $$;
