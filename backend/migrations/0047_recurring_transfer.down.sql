-- Transfer rules cannot exist without the column, so they are deleted (FORCE RLS applies to the owner too, hence
-- the toggle). The occurrences already made stay: two ordinary transfer legs, their rule_id cleared by the FK.
ALTER TABLE recurrence_rule NO FORCE ROW LEVEL SECURITY;
DELETE FROM recurrence_rule WHERE kind = 'transfer';
ALTER TABLE recurrence_rule FORCE ROW LEVEL SECURITY;

DROP TRIGGER rule_transfer_check ON recurrence_rule;
DROP FUNCTION pw_rule_transfer_check();
DROP POLICY rule_insert ON recurrence_rule;
DROP POLICY rule_update ON recurrence_rule;
DROP POLICY rule_delete ON recurrence_rule;
CREATE POLICY rule_insert ON recurrence_rule FOR INSERT
    WITH CHECK (pw_can_write(account_id) AND created_by = pw_uid());
CREATE POLICY rule_update ON recurrence_rule FOR UPDATE
    USING (pw_can_write(account_id)) WITH CHECK (pw_can_write(account_id));
CREATE POLICY rule_delete ON recurrence_rule FOR DELETE USING (pw_can_write(account_id));
DROP INDEX recurrence_rule_to_account;
ALTER TABLE recurrence_rule
    DROP CONSTRAINT rule_transfer_shape,
    DROP CONSTRAINT recurrence_rule_kind_check,
    ADD CONSTRAINT recurrence_rule_kind_check CHECK (kind IN ('expense', 'income'));
ALTER TABLE recurrence_rule DROP COLUMN to_account_id;
