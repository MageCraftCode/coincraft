-- Back to the 0004 state; the cluster-wide pwallet_rls role is not dropped (other databases).
ALTER FUNCTION pw_uid() OWNER TO CURRENT_USER;
ALTER FUNCTION pw_account_access(uuid) OWNER TO CURRENT_USER;
ALTER FUNCTION pw_can_write(uuid) OWNER TO CURRENT_USER;
ALTER FUNCTION pw_entry_account(uuid) OWNER TO CURRENT_USER;
ALTER FUNCTION pw_category_visible(uuid) OWNER TO CURRENT_USER;
ALTER FUNCTION pw_tag_visible(uuid) OWNER TO CURRENT_USER;
ALTER FUNCTION pw_entry_check() OWNER TO CURRENT_USER;
ALTER FUNCTION pw_entry_tag_check() OWNER TO CURRENT_USER;
ALTER FUNCTION pw_user_system_categories() OWNER TO CURRENT_USER;
DROP TRIGGER IF EXISTS category_check ON category;
DROP FUNCTION IF EXISTS pw_category_check();
CREATE OR REPLACE FUNCTION pw_entry_check() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = public, pg_temp AS $$
DECLARE acc_owner uuid; c record;
BEGIN
    IF NEW.category_id IS NOT NULL THEN
        SELECT owner_id INTO acc_owner FROM account WHERE id = NEW.account_id;
        SELECT owner_id, kind INTO c FROM category WHERE id = NEW.category_id;
        IF c.owner_id IS DISTINCT FROM acc_owner OR c.kind IS DISTINCT FROM NEW.kind THEN
            RAISE EXCEPTION 'entry category must belong to the account owner and match the entry kind'
                USING ERRCODE = '23514';
        END IF;
    END IF;
    RETURN NEW;
END $$;
ALTER FUNCTION pw_uid() RESET search_path;
REVOKE ALL ON account, account_share, category, tag, entry, entry_tag, app_user FROM pwallet_rls;
REVOKE USAGE ON SCHEMA public FROM pwallet_rls;
