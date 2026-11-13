-- Review "Descartar": a dismissed message leaves every queue and the pairing pool; nothing else changes.
ALTER TABLE inbound_message ADD COLUMN dismissed_at timestamptz;
