-- 0 % installment purchases: a plan owns N ordinary expense entries (cuotas) in one account.
-- Plan access = access to its account (view reads; edit/owner write), same helpers as recurrence_rule (0015).
CREATE TABLE installment_plan (
    id              uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    account_id      uuid NOT NULL REFERENCES account ON DELETE CASCADE,
    total           numeric(19,4) NOT NULL CHECK (total > 0),
    currency        text NOT NULL,
    n               int NOT NULL CHECK (n BETWEEN 2 AND 60),
    first_date      date NOT NULL,
    paid_off_on     date,
    idempotency_key text CHECK (idempotency_key IS NULL OR length(idempotency_key) BETWEEN 1 AND 100),
    created_by      uuid REFERENCES app_user ON DELETE SET NULL,
    created_at      timestamptz NOT NULL DEFAULT now(),
    -- target of entry's composite FK: a cuota must live in the plan's own account
    UNIQUE (id, account_id)
);
CREATE INDEX installment_plan_account ON installment_plan (account_id);
CREATE UNIQUE INDEX installment_plan_idempotency ON installment_plan (created_by, idempotency_key)
    WHERE idempotency_key IS NOT NULL;

ALTER TABLE installment_plan ENABLE ROW LEVEL SECURITY;
ALTER TABLE installment_plan FORCE ROW LEVEL SECURITY;
CREATE POLICY plan_read ON installment_plan FOR SELECT USING (pw_account_access(account_id) IS NOT NULL);
CREATE POLICY plan_insert ON installment_plan FOR INSERT
    WITH CHECK (pw_can_write(account_id) AND created_by = pw_uid());
CREATE POLICY plan_update ON installment_plan FOR UPDATE
    USING (pw_can_write(account_id)) WITH CHECK (pw_can_write(account_id));
CREATE POLICY plan_delete ON installment_plan FOR DELETE USING (pw_can_write(account_id));

-- installment_no: k of N; 0 = the early-payoff entry. Deleting the plan keeps its entries as plain ones.
ALTER TABLE entry
    ADD COLUMN installment_plan_id uuid,
    ADD COLUMN installment_no int CHECK (installment_no >= 0),
    ADD CONSTRAINT entry_installment_fk FOREIGN KEY (installment_plan_id, account_id)
        REFERENCES installment_plan (id, account_id) ON DELETE SET NULL (installment_plan_id),
    ADD CONSTRAINT entry_installment_no UNIQUE (installment_plan_id, installment_no),
    ADD CONSTRAINT entry_installment_has_no CHECK (installment_plan_id IS NULL OR installment_no IS NOT NULL);
