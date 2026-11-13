DELETE FROM fx_rate WHERE source = 'hacienda';
ALTER TABLE fx_rate DROP CONSTRAINT fx_rate_source_check;
ALTER TABLE fx_rate ADD CONSTRAINT fx_rate_source_check CHECK (source IN ('bccr', 'json', 'manual'));
