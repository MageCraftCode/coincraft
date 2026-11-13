-- "Ligar a cobro planificado" in Review: what the link changed, so its Deshacer puts back exactly that (the entry's
-- fields before, or that the link made the entry; the other mails it booked; the merchant rule and link it created).
-- NULL when the mail was not linked from Review. Owner-only like the rest of the row.
ALTER TABLE inbound_message ADD COLUMN link_undo jsonb;
