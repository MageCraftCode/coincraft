-- M9: recurring entries, budgets, and the planned (future-dated) cut-off for balances.

-- Rule access = access to its account (view reads; edit/owner write), same helpers as entry.
CREATE TABLE recurrence_rule (
    id          uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    account_id  uuid NOT NULL REFERENCES account ON DELETE CASCADE,
    kind        text NOT NULL CHECK (kind IN ('expense','income')),
    amount      numeric(19,4) NOT NULL,
    currency    text NOT NULL,
    category_id uuid REFERENCES category ON DELETE SET NULL,
    tag_ids     uuid[] NOT NULL DEFAULT '{}',
    description text NOT NULL DEFAULT '' CHECK (length(description) <= 500),
    variable    boolean NOT NULL DEFAULT false,
    freq        text NOT NULL CHECK (freq IN ('monthly','weekly','yearly')),
    interval    int NOT NULL DEFAULT 1 CHECK (interval >= 1),
    anchor      date NOT NULL,
    end_date    date CHECK (end_date >= anchor),
    created_at  timestamptz NOT NULL DEFAULT now(),
    created_by  uuid REFERENCES app_user ON DELETE SET NULL, -- like entry: the owner's rule outlives its editor
    CHECK (array_position(tag_ids, NULL) IS NULL),
    -- target of entry's composite FK: an occurrence must live in the rule's own account
    UNIQUE (id, account_id)
);
CREATE INDEX recurrence_rule_account ON recurrence_rule (account_id);

ALTER TABLE recurrence_rule ENABLE ROW LEVEL SECURITY;
ALTER TABLE recurrence_rule FORCE ROW LEVEL SECURITY;
CREATE POLICY rule_read ON recurrence_rule FOR SELECT USING (pw_account_access(account_id) IS NOT NULL);
CREATE POLICY rule_insert ON recurrence_rule FOR INSERT
    WITH CHECK (pw_can_write(account_id) AND created_by = pw_uid());
CREATE POLICY rule_update ON recurrence_rule FOR UPDATE
    USING (pw_can_write(account_id)) WITH CHECK (pw_can_write(account_id));
CREATE POLICY rule_delete ON recurrence_rule FOR DELETE USING (pw_can_write(account_id));

-- Same guards as pw_entry_check, checked only on what changed so stale ids (deleted tag/category,
-- SET NULL updates) never block unrelated writes. SECURITY DEFINER: the editor can't see the
-- owner's categories/tags. Access is checked first so a stranger learns nothing about the account.
CREATE FUNCTION pw_rule_check() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = public, pg_temp AS $$
DECLARE acc record; c record;
BEGIN
    -- not on cascaded SET NULL updates (no session user there); RLS covers plain updates
    IF (TG_OP = 'INSERT' OR NEW.account_id IS DISTINCT FROM OLD.account_id) AND NOT pw_can_write(NEW.account_id) THEN
        RAISE EXCEPTION 'no write access to the account' USING ERRCODE = '42501';
    END IF;
    SELECT owner_id, currency INTO acc FROM account WHERE id = NEW.account_id;
    IF TG_OP = 'UPDATE' THEN
        IF NEW.account_id IS DISTINCT FROM OLD.account_id AND acc.owner_id IS DISTINCT FROM
           (SELECT owner_id FROM account WHERE id = OLD.account_id) THEN
            RAISE EXCEPTION 'rule cannot move to an account of another owner' USING ERRCODE = '23514';
        END IF;
        IF NEW.created_at IS DISTINCT FROM OLD.created_at
           OR (NEW.created_by IS DISTINCT FROM OLD.created_by
               AND NOT (NEW.created_by IS NULL
                        AND NOT EXISTS (SELECT 1 FROM app_user WHERE id = OLD.created_by))) THEN
            RAISE EXCEPTION 'rule authorship cannot change' USING ERRCODE = '23514';
        END IF;
    END IF;
    IF TG_OP = 'INSERT' OR NEW.currency IS DISTINCT FROM OLD.currency OR NEW.account_id IS DISTINCT FROM OLD.account_id THEN
        IF NEW.currency IS DISTINCT FROM acc.currency THEN
            RAISE EXCEPTION 'rule currency must equal the account currency' USING ERRCODE = '23514';
        END IF;
    END IF;
    IF NEW.category_id IS NOT NULL AND (TG_OP = 'INSERT'
        OR NEW.category_id IS DISTINCT FROM OLD.category_id
        OR NEW.kind IS DISTINCT FROM OLD.kind OR NEW.account_id IS DISTINCT FROM OLD.account_id) THEN
        SELECT owner_id, kind INTO c FROM category WHERE id = NEW.category_id;
        IF c.owner_id IS DISTINCT FROM acc.owner_id OR c.kind IS DISTINCT FROM NEW.kind THEN
            RAISE EXCEPTION 'rule category must belong to the account owner and match the kind'
                USING ERRCODE = '23514';
        END IF;
    END IF;
    IF (TG_OP = 'INSERT' OR NEW.tag_ids IS DISTINCT FROM OLD.tag_ids OR NEW.account_id IS DISTINCT FROM OLD.account_id)
       AND (SELECT count(*) FROM tag WHERE id = ANY (NEW.tag_ids) AND owner_id = acc.owner_id)
           <> (SELECT count(DISTINCT t) FROM unnest(NEW.tag_ids) t) THEN
        RAISE EXCEPTION 'rule tags must belong to the account owner' USING ERRCODE = '23514';
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER rule_check BEFORE INSERT OR UPDATE ON recurrence_rule
    FOR EACH ROW EXECUTE FUNCTION pw_rule_check();
ALTER FUNCTION pw_rule_check() OWNER TO coincraft_rls;
REVOKE EXECUTE ON FUNCTION pw_rule_check() FROM PUBLIC;

-- Occurrences are ordinary entries. Deleting the rule keeps them (SET NULL on rule_id only).
ALTER TABLE entry
    ADD COLUMN rule_id uuid,
    ADD COLUMN occurrence_date date,
    ADD CONSTRAINT entry_rule_has_date CHECK (rule_id IS NULL OR occurrence_date IS NOT NULL),
    ADD CONSTRAINT entry_rule_fk FOREIGN KEY (rule_id, account_id)
        REFERENCES recurrence_rule (id, account_id) ON DELETE SET NULL (rule_id),
    ADD CONSTRAINT entry_occurrence UNIQUE (rule_id, occurrence_date);

-- Budgets are private to their owner (never shared), so the policies are plain owner matches.
CREATE TABLE budget (
    id          uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    owner_id    uuid NOT NULL REFERENCES app_user ON DELETE CASCADE,
    name        text NOT NULL CHECK (length(name) BETWEEN 1 AND 100),
    category_id uuid NOT NULL REFERENCES category ON DELETE CASCADE,
    account_ids uuid[],
    carry       boolean NOT NULL DEFAULT false,
    start_month date NOT NULL CHECK (extract(day FROM start_month) = 1),
    created_at  timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX budget_owner ON budget (owner_id);
CREATE TABLE budget_limit (
    budget_id  uuid NOT NULL REFERENCES budget ON DELETE CASCADE,
    from_month date NOT NULL CHECK (extract(day FROM from_month) = 1),
    amount     numeric(19,4) NOT NULL CHECK (amount >= 0),
    PRIMARY KEY (budget_id, from_month)
);
CREATE TABLE budget_carry_override (
    budget_id uuid NOT NULL REFERENCES budget ON DELETE CASCADE,
    month     date NOT NULL CHECK (extract(day FROM month) = 1),
    amount    numeric(19,4) NOT NULL,
    PRIMARY KEY (budget_id, month)
);

ALTER TABLE budget ENABLE ROW LEVEL SECURITY;
ALTER TABLE budget FORCE ROW LEVEL SECURITY;
CREATE POLICY budget_owner ON budget FOR ALL
    USING (owner_id = pw_uid()) WITH CHECK (owner_id = pw_uid());
-- The subselect goes through budget's own owner-only policy.
ALTER TABLE budget_limit ENABLE ROW LEVEL SECURITY;
ALTER TABLE budget_limit FORCE ROW LEVEL SECURITY;
CREATE POLICY budget_limit_owner ON budget_limit FOR ALL
    USING (EXISTS (SELECT 1 FROM budget b WHERE b.id = budget_id))
    WITH CHECK (EXISTS (SELECT 1 FROM budget b WHERE b.id = budget_id));
ALTER TABLE budget_carry_override ENABLE ROW LEVEL SECURITY;
ALTER TABLE budget_carry_override FORCE ROW LEVEL SECURITY;
CREATE POLICY budget_carry_owner ON budget_carry_override FOR ALL
    USING (EXISTS (SELECT 1 FROM budget b WHERE b.id = budget_id))
    WITH CHECK (EXISTS (SELECT 1 FROM budget b WHERE b.id = budget_id));

-- The budget's category and every listed account must be the owner's own or visible to them.
-- Checked only when set/changed: a revoked share or deleted account leaves a stale id in
-- account_ids (no FK); reads still go through entry RLS, so it is harmless and must not block edits.
CREATE FUNCTION pw_budget_check() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF (TG_OP = 'INSERT' OR NEW.category_id IS DISTINCT FROM OLD.category_id)
       AND NOT EXISTS (SELECT 1 FROM category WHERE id = NEW.category_id AND owner_id = NEW.owner_id) THEN
        RAISE EXCEPTION 'budget category must be the owner''s' USING ERRCODE = '23514';
    END IF;
    IF (TG_OP = 'INSERT' OR NEW.account_ids IS DISTINCT FROM OLD.account_ids)
       AND EXISTS (SELECT 1 FROM unnest(NEW.account_ids) a WHERE pw_account_access(a) IS NULL) THEN
        RAISE EXCEPTION 'budget accounts must be visible to the owner' USING ERRCODE = '23514';
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER budget_check BEFORE INSERT OR UPDATE ON budget
    FOR EACH ROW EXECUTE FUNCTION pw_budget_check();
-- SECURITY INVOKER (RLS applies to the caller); owned by the helper role only to satisfy the 0014 ownership rule.
ALTER FUNCTION pw_budget_check() OWNER TO coincraft_rls;

-- Planned (future-dated) entries are not in today's balance. Same ACL/owner as 0009 (REPLACE keeps both).
CREATE OR REPLACE FUNCTION pw_account_balance(acc uuid) RETURNS numeric
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = public, pg_temp AS $$
    SELECT a.initial_balance + COALESCE((SELECT sum(e.amount) FROM entry e
                                         WHERE e.account_id = a.id AND e.occurred_at <= now()
                                           AND NOT EXISTS (SELECT 1 FROM entry c WHERE c.split_parent_id = e.id)), 0)
    FROM account a WHERE a.id = acc AND pw_account_access(acc) IS NOT NULL
$$;
