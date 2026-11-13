-- Role guards beyond 0003/0005: neither role may inherit or hand out rights through membership.
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_auth_members m
               WHERE 'pwallet_rls'::regrole IN (m.roleid, m.member)
                  OR m.member = 'pwallet_app'::regrole) THEN
        RAISE EXCEPTION 'pwallet_rls must have no memberships or members, pwallet_app no memberships';
    END IF;
END $$;

-- Entry integrity, as in 0005, but the category check no longer runs on unrelated updates.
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
