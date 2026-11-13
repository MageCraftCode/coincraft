DROP FUNCTION pw_live_attachments();
DROP FUNCTION pw_convert(numeric, text, text, timestamptz, numeric);
ALTER TABLE account DROP CONSTRAINT account_currency_supported;
ALTER TABLE app_user DROP CONSTRAINT main_currency_supported;
ALTER TABLE entry RENAME COLUMN fx_override TO rate_to_main;
DROP TABLE job;
DROP TABLE fx_source;
DROP TABLE fx_rate;
DROP TABLE attachment;
