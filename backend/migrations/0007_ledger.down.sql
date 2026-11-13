DROP TRIGGER entry_deferred_check ON entry;
DROP FUNCTION pw_entry_deferred_check(), pw_map_category(uuid, uuid), pw_map_tags(uuid, uuid[]);

-- Back to the 0004 policy and visibility bodies (CREATE OR REPLACE keeps the pwallet_rls owner).
DROP POLICY entry_tag_read ON entry_tag;
CREATE POLICY entry_tag_read   ON entry_tag FOR SELECT
    USING (pw_account_access(pw_entry_account(entry_id)) IS NOT NULL);
-- shortcut: scans entries per category/tag row; add a materialised visibility path if lists get slow.
CREATE OR REPLACE FUNCTION pw_category_visible(cat uuid) RETURNS boolean
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = public, pg_temp AS $$
    SELECT EXISTS (SELECT 1 FROM entry e WHERE e.category_id = cat
                   AND pw_account_access(e.account_id) IS NOT NULL)
$$;
CREATE OR REPLACE FUNCTION pw_tag_visible(t uuid) RETURNS boolean
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = public, pg_temp AS $$
    SELECT EXISTS (SELECT 1 FROM entry_tag et JOIN entry e ON e.id = et.entry_id
                   WHERE et.tag_id = t AND pw_account_access(e.account_id) IS NOT NULL)
$$;

-- Back to the 0006 body.
CREATE OR REPLACE FUNCTION pw_entry_check() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = public, pg_temp AS $$
DECLARE acc_owner uuid; c record; p record;
BEGIN
    SELECT owner_id INTO acc_owner FROM account WHERE id = NEW.account_id;
    IF TG_OP = 'UPDATE' THEN
        -- An editor may write entries, never take them into an account of another owner.
        IF NEW.account_id IS DISTINCT FROM OLD.account_id AND acc_owner IS DISTINCT FROM
           (SELECT owner_id FROM account WHERE id = OLD.account_id) THEN
            RAISE EXCEPTION 'entry cannot move to an account of another owner' USING ERRCODE = '23514';
        END IF;
        -- Authorship is fixed; created_by only goes NULL through ON DELETE SET NULL.
        IF NEW.created_at IS DISTINCT FROM OLD.created_at
           OR (NEW.created_by IS DISTINCT FROM OLD.created_by
               AND NOT (NEW.created_by IS NULL
                        AND NOT EXISTS (SELECT 1 FROM app_user WHERE id = OLD.created_by))) THEN
            RAISE EXCEPTION 'entry authorship cannot change' USING ERRCODE = '23514';
        END IF;
    END IF;
    -- Only when the category, kind or account changes: an ON DELETE SET NULL cascade on
    -- created_by fires this while the owner's accounts and categories are being deleted.
    IF NEW.category_id IS NOT NULL AND (TG_OP = 'INSERT'
        OR NEW.category_id IS DISTINCT FROM OLD.category_id
        OR NEW.kind IS DISTINCT FROM OLD.kind OR NEW.account_id IS DISTINCT FROM OLD.account_id) THEN
        SELECT owner_id, kind INTO c FROM category WHERE id = NEW.category_id;
        IF c.owner_id IS DISTINCT FROM acc_owner OR c.kind IS DISTINCT FROM NEW.kind THEN
            RAISE EXCEPTION 'entry category must belong to the account owner and match the entry kind'
                USING ERRCODE = '23514';
        END IF;
    END IF;
    -- Pair: a transfer the caller can write, of opposite sign. One generic error whether the
    -- id is missing or just not writable, so it is no existence oracle.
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
    RETURN NEW;
END $$;

-- Without split_parent_id a part is a plain entry and would count twice next to its parent.
-- row_security off: a non-bypass migration owner gets an error here instead of deleting nothing.
SET LOCAL row_security = off;
DELETE FROM entry WHERE split_parent_id IS NOT NULL;
DROP INDEX entry_idempotency, entry_split_parent, entry_category_account;
ALTER TABLE entry
    DROP CONSTRAINT entry_location_pair,
    DROP CONSTRAINT entry_accuracy_needs_location,
    DROP COLUMN time_known, DROP COLUMN rate_to_main, DROP COLUMN review_state, DROP COLUMN external_ref,
    DROP COLUMN latitude, DROP COLUMN longitude, DROP COLUMN accuracy_m, DROP COLUMN split_parent_id,
    DROP COLUMN foreign_category, DROP COLUMN idempotency_key;
ALTER TABLE tag DROP COLUMN archived;
ALTER TABLE category DROP COLUMN icon, DROP COLUMN color, DROP COLUMN archived;
ALTER TABLE account DROP COLUMN type, DROP COLUMN initial_balance, DROP COLUMN balance_limit,
    DROP COLUMN archived, DROP COLUMN sort_order;
