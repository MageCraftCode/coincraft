-- The merchant rule whose bank movements may fulfil this recurring rule's occurrences, linked by hand from
-- Configuración → Importación bancaria. A rule belongs to at most one merchant rule; a merchant rule to many.
-- Only imports of the merchant rule's owner follow the link (the importer looks the merchant rule up by owner).
-- Who may link is checked in the API (PUT /bank-import/rules: the caller owns the merchant rule and the account), not
-- in RLS: a WITH CHECK on bank_rule_id would refuse an editor's ordinary update of a rule the owner linked.
ALTER TABLE recurrence_rule ADD COLUMN bank_rule_id uuid REFERENCES bank_rule ON DELETE SET NULL;
CREATE INDEX recurrence_rule_bank_rule ON recurrence_rule (bank_rule_id);
