-- Back to 0010's body (record r; fails on a session's first override call).
CREATE OR REPLACE FUNCTION pw_convert(amount numeric, cur text, target text, at timestamptz, override numeric)
RETURNS numeric
LANGUAGE plpgsql STABLE SECURITY INVOKER SET search_path = public, pg_temp AS $$
DECLARE r record;
BEGIN
    IF cur = target THEN
        RETURN amount;
    END IF;
    IF override IS NULL THEN
        SELECT greatest(f.buy, f.sell) AS hi, least(f.buy, f.sell) AS lo INTO r FROM fx_rate f
        WHERE f.base = 'USD' AND f.quote = 'CRC' AND f.day <= (at AT TIME ZONE 'America/Costa_Rica')::date
        ORDER BY f.day DESC LIMIT 1;
    END IF;
    IF cur = 'USD' AND target = 'CRC' THEN
        RETURN round(amount * coalesce(override, r.hi), 4);
    ELSIF cur = 'CRC' AND target = 'USD' THEN
        RETURN round(amount / coalesce(override, r.lo), 4);
    END IF;
    RETURN NULL;
END $$;
