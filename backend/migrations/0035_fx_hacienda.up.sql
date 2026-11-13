-- EUR/CRC from the Ministerio de Hacienda API is a fourth rate source.
ALTER TABLE fx_rate DROP CONSTRAINT fx_rate_source_check;
ALTER TABLE fx_rate ADD CONSTRAINT fx_rate_source_check CHECK (source IN ('bccr', 'json', 'manual', 'hacienda'));
