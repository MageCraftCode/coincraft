-- M4b schema: entry attachments (RLS like entry_tag), USD/CRC rates with their source and job
-- bookkeeping, the per-entry rate renamed to an override, supported currencies, and the
-- read-time conversion helper.

-- Files live in PW_ATTACHMENT_DIR named by id; the row never holds a path.
CREATE TABLE attachment (
    id         UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    entry_id   UUID NOT NULL REFERENCES entry (id) ON DELETE CASCADE,
    created_by UUID REFERENCES app_user (id) ON DELETE SET NULL,
    mime       TEXT NOT NULL CHECK (mime IN ('image/jpeg', 'image/png', 'image/webp', 'application/pdf')),
    size       INTEGER NOT NULL CHECK (size BETWEEN 1 AND 10485760),
    sha256     BYTEA NOT NULL CHECK (length(sha256) = 32),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX attachment_entry ON attachment (entry_id);
ALTER TABLE attachment ENABLE ROW LEVEL SECURITY;
ALTER TABLE attachment FORCE ROW LEVEL SECURITY;
CREATE POLICY attachment_read   ON attachment FOR SELECT USING (pw_entry_account(entry_id) IS NOT NULL);
CREATE POLICY attachment_insert ON attachment FOR INSERT
    WITH CHECK (pw_can_write(pw_entry_account(entry_id)) AND created_by = pw_uid());
CREATE POLICY attachment_delete ON attachment FOR DELETE USING (pw_can_write(pw_entry_account(entry_id)));
-- Rows never change: no UPDATE grant (0003's default privileges would add one).
REVOKE ALL ON attachment FROM pwallet_app;
GRANT SELECT, INSERT, DELETE ON attachment TO pwallet_app;

-- Public data, no RLS: anyone signed in may read rates. Writes are admin-only, checked in the
-- handler (the FX job and the admin routes run as the app role).
CREATE TABLE fx_rate (
    day        DATE NOT NULL,
    base       TEXT NOT NULL,
    quote      TEXT NOT NULL,
    buy        NUMERIC(19, 8) NOT NULL CHECK (buy > 0),
    sell       NUMERIC(19, 8) NOT NULL CHECK (sell > 0),
    source     TEXT NOT NULL CHECK (source IN ('bccr', 'json', 'manual')),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (day, base, quote)
);
REVOKE ALL ON fx_rate FROM pwallet_app;
GRANT SELECT, INSERT, UPDATE ON fx_rate TO pwallet_app;

-- The one active FX source of the instance (admin check in the handler).
CREATE TABLE fx_source (
    id          BOOLEAN PRIMARY KEY DEFAULT true CHECK (id),
    kind        TEXT NOT NULL DEFAULT 'bccr' CHECK (kind IN ('bccr', 'json', 'manual')),
    url         TEXT,
    date_format TEXT,
    auth        TEXT NOT NULL DEFAULT 'bearer' CHECK (auth IN ('none', 'bearer', 'header')),
    auth_header TEXT,
    items_path  TEXT,
    date_field  TEXT,
    buy_field   TEXT,
    sell_field  TEXT,
    updated_at  TIMESTAMPTZ NOT NULL DEFAULT now()
);
INSERT INTO fx_source (kind, url)
    VALUES ('bccr', 'https://apim.bccr.fi.cr/SDDE/api/Bccr.Ge.SDDE.Publico.Indicadores.API');
REVOKE ALL ON fx_source FROM pwallet_app;
GRANT SELECT, UPDATE ON fx_source TO pwallet_app;

-- Background job bookkeeping, one row per job kind.
CREATE TABLE job (
    kind        TEXT PRIMARY KEY,
    last_run_at TIMESTAMPTZ,
    last_ok_at  TIMESTAMPTZ,
    last_error  TEXT,
    attempts    INTEGER NOT NULL DEFAULT 0,
    paused      BOOLEAN NOT NULL DEFAULT false
);
REVOKE ALL ON job FROM pwallet_app;
GRANT SELECT, INSERT, UPDATE ON job TO pwallet_app;

-- CRC per 1 USD for this entry (manual or imported); replaces both table rates when set.
ALTER TABLE entry RENAME COLUMN rate_to_main TO fx_override;

-- Widen with a new migration when currencies are added (money::CURRENCIES).
ALTER TABLE app_user ADD CONSTRAINT main_currency_supported CHECK (main_currency IN ('CRC', 'USD')) NOT VALID;
ALTER TABLE app_user VALIDATE CONSTRAINT main_currency_supported;
ALTER TABLE account ADD CONSTRAINT account_currency_supported CHECK (currency IN ('CRC', 'USD')) NOT VALID;
ALTER TABLE account VALIDATE CONSTRAINT account_currency_supported;

-- `amount` in `target`, always the higher number for the direction: USD→CRC × max(buy, sell),
-- CRC→USD ÷ min(buy, sell); `override` (CRC per USD) replaces both. Rate = latest day on or
-- before the Costa Rica date of `at`. Anything else, or no rate ⇒ NULL. INVOKER: fx_rate is
-- readable by the app anyway.
CREATE FUNCTION pw_convert(amount numeric, cur text, target text, at timestamptz, override numeric)
RETURNS numeric
-- plpgsql, not sql: the same-currency case returns before any lookup, which keeps the entry
-- list at its 0009 speed (sql-checks/visibility_bench.sql).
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
ALTER FUNCTION pw_convert(numeric, text, text, timestamptz, numeric) OWNER TO pwallet_rls;
REVOKE ALL ON FUNCTION pw_convert(numeric, text, text, timestamptz, numeric) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION pw_convert(numeric, text, text, timestamptz, numeric) TO pwallet_app;

-- Every attachment id, for the orphan-file sweep only (ids, nothing else).
CREATE FUNCTION pw_live_attachments() RETURNS SETOF uuid
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = public, pg_temp AS $$
    SELECT id FROM attachment
$$;
GRANT SELECT ON attachment TO pwallet_rls;
ALTER FUNCTION pw_live_attachments() OWNER TO pwallet_rls;
REVOKE ALL ON FUNCTION pw_live_attachments() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION pw_live_attachments() TO pwallet_app;
