-- Ledger columns M3 left out (spec §6), integrity the API relies on, the write-side
-- category/tag mapping for editors, and cheaper category/tag visibility (M3 carry-over).

ALTER TABLE account
    ADD COLUMN type TEXT NOT NULL DEFAULT 'bank' CHECK (type IN ('cash', 'bank', 'card', 'savings', 'other')),
    ADD COLUMN initial_balance NUMERIC(19, 4) NOT NULL DEFAULT 0,
    ADD COLUMN balance_limit NUMERIC(19, 4),
    ADD COLUMN archived BOOLEAN NOT NULL DEFAULT false,
    ADD COLUMN sort_order INTEGER NOT NULL DEFAULT 0;

ALTER TABLE category
    ADD COLUMN icon TEXT CHECK (icon ~ '^[a-z0-9-]{1,40}$'),
    ADD COLUMN color TEXT CHECK (color ~ '^#[0-9a-f]{6}$'),
    ADD COLUMN archived BOOLEAN NOT NULL DEFAULT false;
ALTER TABLE tag ADD COLUMN archived BOOLEAN NOT NULL DEFAULT false;

ALTER TABLE entry
    ADD COLUMN time_known BOOLEAN NOT NULL DEFAULT true,
    ADD COLUMN rate_to_main NUMERIC(19, 8) CHECK (rate_to_main > 0),
    ADD COLUMN review_state TEXT NOT NULL DEFAULT 'none' CHECK (review_state IN ('none', 'unreviewed', 'guessed')),
    ADD COLUMN external_ref TEXT CHECK (length(external_ref) BETWEEN 1 AND 200),
    ADD COLUMN latitude NUMERIC(9, 6) CHECK (latitude BETWEEN -90 AND 90),
    ADD COLUMN longitude NUMERIC(9, 6) CHECK (longitude BETWEEN -180 AND 180),
    ADD COLUMN accuracy_m REAL CHECK (accuracy_m >= 0),
    ADD COLUMN split_parent_id UUID REFERENCES entry (id) ON DELETE CASCADE,
    -- Editor's category name when the owner had no match (owner sees "<name> · <editor>").
    ADD COLUMN foreign_category TEXT CHECK (foreign_category = btrim(foreign_category) AND length(foreign_category) BETWEEN 1 AND 60),
    ADD COLUMN idempotency_key TEXT CHECK (length(idempotency_key) BETWEEN 1 AND 100),
    ADD CONSTRAINT entry_location_pair CHECK ((latitude IS NULL) = (longitude IS NULL)),
    ADD CONSTRAINT entry_accuracy_needs_location CHECK (accuracy_m IS NULL OR latitude IS NOT NULL);
CREATE UNIQUE INDEX entry_idempotency ON entry (account_id, idempotency_key) WHERE idempotency_key IS NOT NULL;
CREATE INDEX entry_split_parent ON entry (split_parent_id);
CREATE INDEX entry_category_account ON entry (category_id, account_id);

-- Row checks: everything from 0006 plus currency and split rules.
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

-- Checked at commit, so multi-statement writes (transfer legs, split parts) may pass through
-- half states inside their transaction but never commit one.
CREATE FUNCTION pw_entry_deferred_check() RETURNS trigger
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
CREATE CONSTRAINT TRIGGER entry_deferred_check AFTER INSERT OR UPDATE OR DELETE ON entry
    DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION pw_entry_deferred_check();

-- Editor writes with their own category; the owner's match by name+kind, else the owner's Shared.
-- NULL when the caller can't write the account or `mine` isn't theirs. Returns ids only, never names.
CREATE FUNCTION pw_map_category(acc uuid, mine uuid) RETURNS uuid
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = public, pg_temp AS $$
    WITH m AS (SELECT name, kind FROM category WHERE id = mine AND owner_id = pw_uid()),
         o AS (SELECT owner_id FROM account WHERE id = acc AND pw_can_write(acc))
    SELECT COALESCE(
        (SELECT c.id FROM category c, m, o WHERE c.owner_id = o.owner_id AND c.kind = m.kind
           AND NOT c.is_system AND lower(c.name) = lower(m.name)),
        (SELECT c.id FROM category c, m, o WHERE c.owner_id = o.owner_id AND c.is_system AND c.kind = m.kind))
$$;
CREATE FUNCTION pw_map_tags(acc uuid, mine uuid[]) RETURNS uuid[]
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = public, pg_temp AS $$
    SELECT COALESCE(array_agg(DISTINCT t.id), '{}')
    FROM tag m JOIN account a ON a.id = acc AND pw_can_write(acc)
    JOIN tag t ON t.owner_id = a.owner_id AND lower(t.name) = lower(m.name)
    WHERE m.id = ANY (mine) AND m.owner_id = pw_uid()
$$;

-- Cheaper visibility (M3 carry-over): a non-owner sees a category/tag only through a share,
-- so start from the caller's share rows instead of scanning every entry using the category.
-- Category: one (category_id, account_id) index probe per share row; the plain join form let
-- the planner scan every entry of the shared accounts per category (65 ms vs 0.7 ms at 50k).
CREATE OR REPLACE FUNCTION pw_category_visible(cat uuid) RETURNS boolean
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = public, pg_temp AS $$
    SELECT EXISTS (SELECT 1 FROM account_share s
                   WHERE s.user_id = pw_uid()
                     AND EXISTS (SELECT 1 FROM entry e WHERE e.category_id = cat AND e.account_id = s.account_id))
$$;
-- Tag: the join form measured faster than a per-share probe (11 ms vs 17 ms for 20 tags).
CREATE OR REPLACE FUNCTION pw_tag_visible(t uuid) RETURNS boolean
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = public, pg_temp AS $$
    SELECT EXISTS (SELECT 1 FROM account_share s JOIN entry e ON e.account_id = s.account_id
                   JOIN entry_tag et ON et.entry_id = e.id
                   WHERE s.user_id = pw_uid() AND et.tag_id = t)
$$;
-- Same rows as 0004's policy: pw_entry_account is already NULL for an entry the caller
-- can't see, so the outer pw_account_access only doubled the per-row cost.
DROP POLICY entry_tag_read ON entry_tag;
CREATE POLICY entry_tag_read ON entry_tag FOR SELECT USING (pw_entry_account(entry_id) IS NOT NULL);

ALTER FUNCTION pw_entry_deferred_check() OWNER TO pwallet_rls;
ALTER FUNCTION pw_map_category(uuid, uuid) OWNER TO pwallet_rls;
ALTER FUNCTION pw_map_tags(uuid, uuid[]) OWNER TO pwallet_rls;
REVOKE EXECUTE ON FUNCTION pw_map_category(uuid, uuid), pw_map_tags(uuid, uuid[]) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION pw_map_category(uuid, uuid), pw_map_tags(uuid, uuid[]) TO pwallet_app;
