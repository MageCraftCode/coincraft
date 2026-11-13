-- The app role must never bypass RLS (it may have been created by hand before 0003 ran).
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'pwallet_app'
               AND (rolsuper OR rolbypassrls OR rolreplication)) THEN
        RAISE EXCEPTION 'role pwallet_app must not be SUPERUSER, BYPASSRLS or REPLICATION';
    END IF;
END $$;

-- Dedicated owner for the RLS helper and trigger functions: BYPASSRLS so they can read across
-- policies, but no login, no superuser and only the grants below.
DO $$
BEGIN
    CREATE ROLE pwallet_rls NOLOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION BYPASSRLS;
EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL;
END $$;
DO $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'pwallet_rls' AND rolbypassrls
                   AND NOT (rolsuper OR rolcanlogin OR rolcreaterole OR rolcreatedb
                            OR rolreplication))
       OR EXISTS (SELECT 1 FROM pg_auth_members m JOIN pg_roles r ON r.oid = m.member
                  WHERE r.rolname = 'pwallet_rls') THEN
        RAISE EXCEPTION 'role pwallet_rls must be NOLOGIN BYPASSRLS with no other attribute or membership';
    END IF;
END $$;

GRANT USAGE ON SCHEMA public TO pwallet_rls;
GRANT SELECT ON account, account_share, category, tag, entry, entry_tag, app_user TO pwallet_rls;
GRANT INSERT ON category TO pwallet_rls;

-- pw_uid() reads only a setting; pin its search_path like the definer functions.
ALTER FUNCTION pw_uid() SET search_path = pg_catalog, pg_temp;

-- Entry integrity RLS can't express. Runs as the definer, so access checks go through
-- pw_account_access()/pw_can_write(), which answer for the caller's pw_uid().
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
    IF NEW.category_id IS NOT NULL THEN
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

-- A category's kind is fixed: entries using it must keep kind = category kind.
CREATE FUNCTION pw_category_check() RETURNS trigger
LANGUAGE plpgsql SET search_path = public, pg_temp AS $$
BEGIN
    IF NEW.kind IS DISTINCT FROM OLD.kind THEN
        RAISE EXCEPTION 'category kind cannot change' USING ERRCODE = '23514';
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER category_check BEFORE UPDATE ON category
    FOR EACH ROW EXECUTE FUNCTION pw_category_check();

ALTER FUNCTION pw_uid() OWNER TO pwallet_rls;
ALTER FUNCTION pw_account_access(uuid) OWNER TO pwallet_rls;
ALTER FUNCTION pw_can_write(uuid) OWNER TO pwallet_rls;
ALTER FUNCTION pw_entry_account(uuid) OWNER TO pwallet_rls;
ALTER FUNCTION pw_category_visible(uuid) OWNER TO pwallet_rls;
ALTER FUNCTION pw_tag_visible(uuid) OWNER TO pwallet_rls;
ALTER FUNCTION pw_entry_check() OWNER TO pwallet_rls;
ALTER FUNCTION pw_entry_tag_check() OWNER TO pwallet_rls;
ALTER FUNCTION pw_user_system_categories() OWNER TO pwallet_rls;
ALTER FUNCTION pw_category_check() OWNER TO pwallet_rls;
