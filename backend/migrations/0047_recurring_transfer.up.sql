-- Recurring transfers: a rule of kind 'transfer' moves `amount` (in the source account's currency) from
-- `account_id` to `to_account_id` on every occurrence. Its occurrence is a normal transfer pair: the outgoing
-- leg carries (rule_id, occurrence_date), so entry_occurrence keeps the job idempotent for both legs.
ALTER TABLE recurrence_rule ADD COLUMN to_account_id uuid REFERENCES account ON DELETE CASCADE;
ALTER TABLE recurrence_rule
    DROP CONSTRAINT recurrence_rule_kind_check,
    ADD CONSTRAINT recurrence_rule_kind_check CHECK (kind IN ('expense', 'income', 'transfer')),
    -- a transfer has a target other than its source and no category, tags or variable amount
    ADD CONSTRAINT rule_transfer_shape CHECK (
        (kind = 'transfer') = (to_account_id IS NOT NULL)
        AND to_account_id IS DISTINCT FROM account_id
        AND (kind <> 'transfer' OR (category_id IS NULL AND NOT variable AND tag_ids = '{}')));
CREATE INDEX recurrence_rule_to_account ON recurrence_rule (to_account_id) WHERE to_account_id IS NOT NULL;

-- Reading stays "can see the source account". Writing a transfer rule needs write access to BOTH accounts,
-- like POST /transfers.
DROP POLICY rule_insert ON recurrence_rule;
DROP POLICY rule_update ON recurrence_rule;
DROP POLICY rule_delete ON recurrence_rule;
CREATE POLICY rule_insert ON recurrence_rule FOR INSERT
    WITH CHECK (pw_can_write(account_id) AND (to_account_id IS NULL OR pw_can_write(to_account_id))
                AND created_by = pw_uid());
CREATE POLICY rule_update ON recurrence_rule FOR UPDATE
    USING (pw_can_write(account_id) AND (to_account_id IS NULL OR pw_can_write(to_account_id)))
    WITH CHECK (pw_can_write(account_id) AND (to_account_id IS NULL OR pw_can_write(to_account_id)));
CREATE POLICY rule_delete ON recurrence_rule FOR DELETE
    USING (pw_can_write(account_id) AND (to_account_id IS NULL OR pw_can_write(to_account_id)));

-- The job runs as the source account's owner, who must be able to write the second leg: both accounts of a
-- transfer rule belong to the same owner (a rule that could never run is refused up front).
CREATE FUNCTION pw_rule_transfer_check() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = public, pg_temp AS $$
BEGIN
    IF NEW.to_account_id IS NOT NULL AND (TG_OP = 'INSERT' OR NEW.to_account_id IS DISTINCT FROM OLD.to_account_id
                                          OR NEW.account_id IS DISTINCT FROM OLD.account_id) THEN
        IF (SELECT owner_id FROM account WHERE id = NEW.to_account_id) IS DISTINCT FROM
           (SELECT owner_id FROM account WHERE id = NEW.account_id) THEN
            RAISE EXCEPTION 'a transfer rule needs two accounts of the same owner' USING ERRCODE = '23514';
        END IF;
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER rule_transfer_check BEFORE INSERT OR UPDATE ON recurrence_rule
    FOR EACH ROW EXECUTE FUNCTION pw_rule_transfer_check();
ALTER FUNCTION pw_rule_transfer_check() OWNER TO coincraft_rls;
REVOKE EXECUTE ON FUNCTION pw_rule_transfer_check() FROM PUBLIC;
