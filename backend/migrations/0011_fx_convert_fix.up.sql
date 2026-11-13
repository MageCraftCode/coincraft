-- 0010's pw_convert read r.hi / r.lo while r was only assigned without an override: the first
-- override call of a session raised 55000 "record r is not assigned yet". Scalars instead.
-- Same rule as money::convert (equivalence test: rls_tests::rust_convert_matches_pw_convert).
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
