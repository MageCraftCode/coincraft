CREATE INDEX entry_category ON entry (category_id);

-- Back to the 0007 bodies.
CREATE OR REPLACE FUNCTION pw_entry_check() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = public, pg_temp AS $$
DECLARE acc record; c record; p record; parent record;
BEGIN
    SELECT owner_id, currency INTO acc FROM account WHERE id = NEW.account_id;
    IF TG_OP = 'UPDATE' THEN
        IF NEW.account_id IS DISTINCT FROM OLD.account_id AND acc.owner_id IS DISTINCT FROM
           (SELECT owner_id FROM account WHERE id = OLD.account_id) THEN
            RAISE EXCEPTION 'entry cannot move to an account of another owner' USING ERRCODE = '23514';
        END IF;
        IF NEW.created_at IS DISTINCT FROM OLD.created_at
           OR (NEW.created_by IS DISTINCT FROM OLD.created_by
               AND NOT (NEW.created_by IS NULL
                        AND NOT EXISTS (SELECT 1 FROM app_user WHERE id = OLD.created_by))) THEN
            RAISE EXCEPTION 'entry authorship cannot change' USING ERRCODE = '23514';
        END IF;
    END IF;
    IF TG_OP = 'INSERT' OR NEW.currency IS DISTINCT FROM OLD.currency OR NEW.account_id IS DISTINCT FROM OLD.account_id THEN
        IF NEW.currency IS DISTINCT FROM acc.currency THEN
            RAISE EXCEPTION 'entry currency must equal the account currency' USING ERRCODE = '23514';
        END IF;
    END IF;
    IF NEW.category_id IS NOT NULL AND (TG_OP = 'INSERT'
        OR NEW.category_id IS DISTINCT FROM OLD.category_id
        OR NEW.kind IS DISTINCT FROM OLD.kind OR NEW.account_id IS DISTINCT FROM OLD.account_id) THEN
        SELECT owner_id, kind INTO c FROM category WHERE id = NEW.category_id;
        IF c.owner_id IS DISTINCT FROM acc.owner_id OR c.kind IS DISTINCT FROM NEW.kind THEN
            RAISE EXCEPTION 'entry category must belong to the account owner and match the entry kind'
                USING ERRCODE = '23514';
        END IF;
    END IF;
    IF NEW.transfer_pair_id IS NOT NULL AND (TG_OP = 'INSERT'
        OR NEW.transfer_pair_id IS DISTINCT FROM OLD.transfer_pair_id
        OR NEW.kind IS DISTINCT FROM OLD.kind OR NEW.amount IS DISTINCT FROM OLD.amount) THEN
        SELECT e.kind, e.amount INTO p FROM entry e
        WHERE e.id = NEW.transfer_pair_id AND pw_can_write(e.account_id);
        IF NOT FOUND OR NEW.kind <> 'transfer' OR p.kind <> 'transfer'
           OR sign(p.amount) = sign(NEW.amount) THEN
            RAISE EXCEPTION 'invalid transfer pair' USING ERRCODE = '23514';
        END IF;
    END IF;
    -- A split part lives in its parent's account, has its kind, and is one level deep.
    IF NEW.split_parent_id IS NOT NULL AND (TG_OP = 'INSERT'
        OR NEW.split_parent_id IS DISTINCT FROM OLD.split_parent_id
        OR NEW.kind IS DISTINCT FROM OLD.kind OR NEW.account_id IS DISTINCT FROM OLD.account_id) THEN
        SELECT e.account_id, e.kind, e.split_parent_id INTO parent FROM entry e WHERE e.id = NEW.split_parent_id;
        IF NOT FOUND OR parent.account_id <> NEW.account_id OR parent.kind <> NEW.kind
           OR parent.kind NOT IN ('expense', 'income') OR parent.split_parent_id IS NOT NULL THEN
            RAISE EXCEPTION 'invalid split part' USING ERRCODE = '23514';
        END IF;
    END IF;
    RETURN NEW;
END $$;

CREATE OR REPLACE FUNCTION pw_entry_deferred_check() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = public, pg_temp AS $$
DECLARE r record; parent_id uuid; parent_amount numeric; parts numeric; n int;
BEGIN
    IF TG_OP <> 'DELETE' THEN
        SELECT id, transfer_pair_id INTO r FROM entry WHERE id = NEW.id;
        IF FOUND AND r.transfer_pair_id IS NOT NULL
           AND (SELECT transfer_pair_id FROM entry WHERE id = r.transfer_pair_id) IS DISTINCT FROM r.id THEN
            RAISE EXCEPTION 'transfer pair must point both ways' USING ERRCODE = '23514';
        END IF;
    END IF;
    parent_id := CASE WHEN TG_OP = 'DELETE' THEN OLD.split_parent_id ELSE COALESCE(NEW.split_parent_id, NEW.id) END;
    IF TG_OP = 'UPDATE' AND OLD.split_parent_id IS DISTINCT FROM NEW.split_parent_id AND OLD.split_parent_id IS NOT NULL THEN
        parent_id := OLD.split_parent_id;  -- re-checked below; the new parent is checked by its own row event
    END IF;
    IF parent_id IS NOT NULL THEN
        SELECT amount INTO parent_amount FROM entry WHERE id = parent_id;
        IF FOUND THEN
            SELECT count(*), COALESCE(sum(amount), 0) INTO n, parts FROM entry WHERE split_parent_id = parent_id;
            IF n > 0 AND (n < 2 OR parts <> parent_amount) THEN
                RAISE EXCEPTION 'split parts must be at least two and sum to the parent' USING ERRCODE = '23514';
            END IF;
        END IF;
    END IF;
    RETURN NULL;
END $$;
