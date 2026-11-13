-- Integrity gaps found in review of 0007: split parts never move, a parent with parts keeps
-- its account and kind, the split-parent lookup is no existence oracle, and a transfer pair
-- must stay mutual even when only one leg is touched. entry_category_account replaces entry_category.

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
        -- Splits are replaced (delete + insert), never moved: no part changes parent, no parent becomes a part.
        IF NEW.split_parent_id IS DISTINCT FROM OLD.split_parent_id THEN
            RAISE EXCEPTION 'split part cannot change parent' USING ERRCODE = '23514';
        END IF;
        -- Parts share their parent's account and kind, so a parent with parts keeps both.
        IF (NEW.account_id IS DISTINCT FROM OLD.account_id OR NEW.kind IS DISTINCT FROM OLD.kind)
           AND EXISTS (SELECT 1 FROM entry WHERE split_parent_id = NEW.id) THEN
            RAISE EXCEPTION 'split parent cannot change account or kind' USING ERRCODE = '23514';
        END IF;
    END IF;
    -- Unknown account ⇒ 23514 here vs 42501 from RLS; accepted, the API answers 404 before this.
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
    -- A split part lives in its parent's account, has its kind, and is one level deep. Same
    -- generic error whether the parent is missing or not writable (no existence oracle).
    IF NEW.split_parent_id IS NOT NULL AND (TG_OP = 'INSERT'
        OR NEW.kind IS DISTINCT FROM OLD.kind OR NEW.account_id IS DISTINCT FROM OLD.account_id) THEN
        SELECT e.account_id, e.kind, e.split_parent_id INTO parent FROM entry e
        WHERE e.id = NEW.split_parent_id AND pw_can_write(e.account_id);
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
        -- Mutual: my pair points back, and nobody but my pair points at me. A transfer with no
        -- pair stays allowed (deleting one leg's account leaves the other one-sided).
        IF FOUND AND ((r.transfer_pair_id IS NOT NULL
                       AND (SELECT transfer_pair_id FROM entry WHERE id = r.transfer_pair_id) IS DISTINCT FROM r.id)
                      OR EXISTS (SELECT 1 FROM entry WHERE transfer_pair_id = r.id
                                 AND id IS DISTINCT FROM r.transfer_pair_id)) THEN
            RAISE EXCEPTION 'transfer pair must point both ways' USING ERRCODE = '23514';
        END IF;
    END IF;
    -- split_parent_id never changes after insert, so the row's own parent is the one to re-check.
    parent_id := CASE WHEN TG_OP = 'DELETE' THEN OLD.split_parent_id ELSE COALESCE(NEW.split_parent_id, NEW.id) END;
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

-- entry_category_account (0007) starts with category_id, so it serves every entry_category lookup.
DROP INDEX entry_category;
