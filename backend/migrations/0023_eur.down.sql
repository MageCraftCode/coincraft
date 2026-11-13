-- Refuse (instead of failing on the CHECK with an opaque message) while EUR data exists.
DO $$ BEGIN
    IF EXISTS (SELECT 1 FROM account WHERE currency = 'EUR') OR EXISTS (SELECT 1 FROM app_user WHERE main_currency = 'EUR') THEN
        RAISE EXCEPTION 'cannot revert 0023: EUR accounts exist; archive and convert or delete them first';
    END IF;
END $$;
ALTER TABLE account DROP CONSTRAINT account_currency_supported;
ALTER TABLE account ADD CONSTRAINT account_currency_supported CHECK (currency IN ('CRC', 'USD'));
ALTER TABLE app_user DROP CONSTRAINT main_currency_supported;
ALTER TABLE app_user ADD CONSTRAINT main_currency_supported CHECK (main_currency IN ('CRC', 'USD'));
CREATE OR REPLACE FUNCTION pw_convert(amount numeric, cur text, target text, at timestamptz, override numeric)
RETURNS numeric
LANGUAGE plpgsql STABLE SECURITY INVOKER SET search_path = public, pg_temp AS $$
DECLARE hi numeric; lo numeric;
BEGIN
    IF cur = target THEN
        RETURN amount;
    END IF;
    IF override IS NULL THEN
        SELECT greatest(f.buy, f.sell), least(f.buy, f.sell) INTO hi, lo FROM fx_rate f
        WHERE f.base = 'USD' AND f.quote = 'CRC' AND f.day <= (at AT TIME ZONE 'America/Costa_Rica')::date
        ORDER BY f.day DESC LIMIT 1;
    END IF;
    IF cur = 'USD' AND target = 'CRC' THEN
        RETURN round(amount * coalesce(override, hi), 4);
    ELSIF cur = 'CRC' AND target = 'USD' THEN
        RETURN round(amount / coalesce(override, lo), 4);
    END IF;
    RETURN NULL;
END $$;
