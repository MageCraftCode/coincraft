ALTER TABLE app_user ADD COLUMN display_name TEXT NOT NULL DEFAULT ''
    CHECK (display_name = btrim(display_name) AND length(display_name) <= 60);

-- RLS identity: set per transaction by the app (db::as_user). Unset => NULL => no rows.
CREATE FUNCTION pw_uid() RETURNS uuid LANGUAGE sql STABLE
AS $$ SELECT NULLIF(current_setting('app.user_id', true), '')::uuid $$;

CREATE TABLE account (
    id         UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    owner_id   UUID NOT NULL REFERENCES app_user (id) ON DELETE CASCADE,
    name       TEXT NOT NULL CHECK (name = btrim(name) AND length(name) BETWEEN 1 AND 100),
    currency   TEXT NOT NULL CHECK (currency ~ '^[A-Z]{3}$'),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX account_owner ON account (owner_id);

CREATE TABLE account_share (
    account_id UUID NOT NULL REFERENCES account (id) ON DELETE CASCADE,
    user_id    UUID NOT NULL REFERENCES app_user (id) ON DELETE CASCADE,
    permission TEXT NOT NULL CHECK (permission IN ('view', 'edit')),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (account_id, user_id)
);
CREATE INDEX account_share_user ON account_share (user_id);

CREATE TABLE category (
    id        UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    owner_id  UUID NOT NULL REFERENCES app_user (id) ON DELETE CASCADE,
    name      TEXT NOT NULL CHECK (name = btrim(name) AND length(name) BETWEEN 1 AND 60),
    kind      TEXT NOT NULL CHECK (kind IN ('expense', 'income')),
    is_system BOOLEAN NOT NULL DEFAULT false
);
CREATE UNIQUE INDEX category_name ON category (owner_id, kind, lower(name));

CREATE TABLE tag (
    id       UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    owner_id UUID NOT NULL REFERENCES app_user (id) ON DELETE CASCADE,
    name     TEXT NOT NULL CHECK (name = btrim(name) AND length(name) BETWEEN 1 AND 60)
);
CREATE UNIQUE INDEX tag_name ON tag (owner_id, lower(name));

CREATE TABLE entry (
    id               UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    account_id       UUID NOT NULL REFERENCES account (id) ON DELETE CASCADE,
    kind             TEXT NOT NULL CHECK (kind IN ('expense', 'income', 'transfer', 'adjustment')),
    amount           NUMERIC(19, 4) NOT NULL,
    currency         TEXT NOT NULL CHECK (currency ~ '^[A-Z]{3}$'),
    occurred_at      TIMESTAMPTZ NOT NULL,
    -- NO ACTION (not RESTRICT): deleting a user cascades accounts+entries and categories together.
    category_id      UUID REFERENCES category (id),
    description      TEXT NOT NULL DEFAULT '' CHECK (length(description) <= 500),
    transfer_pair_id UUID REFERENCES entry (id) ON DELETE SET NULL DEFERRABLE INITIALLY DEFERRED,
    created_by       UUID REFERENCES app_user (id) ON DELETE SET NULL,
    created_at       TIMESTAMPTZ NOT NULL DEFAULT now(),
    CHECK (kind IN ('expense', 'income') OR category_id IS NULL),
    CHECK (CASE kind WHEN 'expense' THEN amount < 0 WHEN 'income' THEN amount > 0
                     WHEN 'transfer' THEN amount <> 0 ELSE true END)
);
CREATE INDEX entry_account_time ON entry (account_id, occurred_at);
CREATE INDEX entry_category ON entry (category_id);
CREATE INDEX entry_pair ON entry (transfer_pair_id);

CREATE TABLE entry_tag (
    entry_id UUID NOT NULL REFERENCES entry (id) ON DELETE CASCADE,
    tag_id   UUID NOT NULL REFERENCES tag (id) ON DELETE CASCADE,
    PRIMARY KEY (entry_id, tag_id)
);
CREATE INDEX entry_tag_tag ON entry_tag (tag_id);

-- Access helpers. SECURITY DEFINER, owned by the migration owner (a superuser, so RLS does not
-- apply inside them), so policies on account and account_share can consult each other without
-- recursing into RLS. They only ever answer for pw_uid(), the caller's own transaction setting.
CREATE FUNCTION pw_account_access(acc uuid) RETURNS text
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = public, pg_temp AS $$
    SELECT CASE WHEN a.owner_id = pw_uid() THEN 'owner'
                ELSE (SELECT s.permission FROM account_share s
                      WHERE s.account_id = a.id AND s.user_id = pw_uid()) END
    FROM account a WHERE a.id = acc
$$;
CREATE FUNCTION pw_can_write(acc uuid) RETURNS boolean
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = public, pg_temp AS $$
    SELECT coalesce(pw_account_access(acc) IN ('owner', 'edit'), false)
$$;
CREATE FUNCTION pw_entry_account(ent uuid) RETURNS uuid
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = public, pg_temp AS $$
    SELECT account_id FROM entry WHERE id = ent AND pw_account_access(account_id) IS NOT NULL
$$;
-- shortcut: scans entries per category/tag row; add a materialised visibility path if lists get slow.
CREATE FUNCTION pw_category_visible(cat uuid) RETURNS boolean
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = public, pg_temp AS $$
    SELECT EXISTS (SELECT 1 FROM entry e WHERE e.category_id = cat
                   AND pw_account_access(e.account_id) IS NOT NULL)
$$;
CREATE FUNCTION pw_tag_visible(t uuid) RETURNS boolean
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = public, pg_temp AS $$
    SELECT EXISTS (SELECT 1 FROM entry_tag et JOIN entry e ON e.id = et.entry_id
                   WHERE et.tag_id = t AND pw_account_access(e.account_id) IS NOT NULL)
$$;
REVOKE EXECUTE ON FUNCTION pw_account_access(uuid), pw_can_write(uuid), pw_entry_account(uuid),
    pw_category_visible(uuid), pw_tag_visible(uuid) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION pw_uid(), pw_account_access(uuid), pw_can_write(uuid), pw_entry_account(uuid),
    pw_category_visible(uuid), pw_tag_visible(uuid) TO pwallet_app;

-- Integrity that RLS can't express: categories/tags of an entry belong to the account owner.
CREATE FUNCTION pw_entry_check() RETURNS trigger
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
CREATE TRIGGER entry_check BEFORE INSERT OR UPDATE ON entry
    FOR EACH ROW EXECUTE FUNCTION pw_entry_check();

CREATE FUNCTION pw_entry_tag_check() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = public, pg_temp AS $$
BEGIN
    IF (SELECT t.owner_id FROM tag t WHERE t.id = NEW.tag_id) IS DISTINCT FROM
       (SELECT a.owner_id FROM entry e JOIN account a ON a.id = e.account_id WHERE e.id = NEW.entry_id) THEN
        RAISE EXCEPTION 'entry tag must belong to the account owner' USING ERRCODE = '23514';
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER entry_tag_check BEFORE INSERT OR UPDATE ON entry_tag
    FOR EACH ROW EXECUTE FUNCTION pw_entry_tag_check();

-- Built-in "Shared" categories (one per kind), created with every user.
CREATE FUNCTION pw_user_system_categories() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = public, pg_temp AS $$
BEGIN
    INSERT INTO category (owner_id, name, kind, is_system)
    VALUES (NEW.id, 'Shared', 'expense', true), (NEW.id, 'Shared', 'income', true);
    RETURN NEW;
END $$;
CREATE TRIGGER user_system_categories AFTER INSERT ON app_user
    FOR EACH ROW EXECUTE FUNCTION pw_user_system_categories();
INSERT INTO category (owner_id, name, kind, is_system)
SELECT u.id, 'Shared', k.kind, true FROM app_user u CROSS JOIN (VALUES ('expense'), ('income')) k (kind);

-- Policies.
ALTER TABLE account ENABLE ROW LEVEL SECURITY;
ALTER TABLE account FORCE ROW LEVEL SECURITY;
-- owner_id first: INSERT ... RETURNING checks this policy on the new row before it is stored,
-- where pw_account_access(id) can't see it yet.
CREATE POLICY account_read   ON account FOR SELECT
    USING (owner_id = pw_uid() OR pw_account_access(id) IS NOT NULL);
CREATE POLICY account_insert ON account FOR INSERT WITH CHECK (owner_id = pw_uid());
CREATE POLICY account_update ON account FOR UPDATE USING (owner_id = pw_uid()) WITH CHECK (owner_id = pw_uid());
CREATE POLICY account_delete ON account FOR DELETE USING (owner_id = pw_uid());

ALTER TABLE account_share ENABLE ROW LEVEL SECURITY;
ALTER TABLE account_share FORCE ROW LEVEL SECURITY;
CREATE POLICY share_read   ON account_share FOR SELECT
    USING (user_id = pw_uid() OR pw_account_access(account_id) = 'owner');
CREATE POLICY share_insert ON account_share FOR INSERT
    WITH CHECK (pw_account_access(account_id) = 'owner' AND user_id <> pw_uid());
CREATE POLICY share_update ON account_share FOR UPDATE
    USING (pw_account_access(account_id) = 'owner')
    WITH CHECK (pw_account_access(account_id) = 'owner' AND user_id <> pw_uid());
CREATE POLICY share_delete ON account_share FOR DELETE USING (pw_account_access(account_id) = 'owner');

ALTER TABLE entry ENABLE ROW LEVEL SECURITY;
ALTER TABLE entry FORCE ROW LEVEL SECURITY;
CREATE POLICY entry_read   ON entry FOR SELECT USING (pw_account_access(account_id) IS NOT NULL);
CREATE POLICY entry_insert ON entry FOR INSERT
    WITH CHECK (pw_can_write(account_id) AND created_by = pw_uid());
CREATE POLICY entry_update ON entry FOR UPDATE
    USING (pw_can_write(account_id)) WITH CHECK (pw_can_write(account_id));
CREATE POLICY entry_delete ON entry FOR DELETE USING (pw_can_write(account_id));

ALTER TABLE category ENABLE ROW LEVEL SECURITY;
ALTER TABLE category FORCE ROW LEVEL SECURITY;
CREATE POLICY category_read   ON category FOR SELECT USING (owner_id = pw_uid() OR pw_category_visible(id));
CREATE POLICY category_insert ON category FOR INSERT WITH CHECK (owner_id = pw_uid() AND NOT is_system);
CREATE POLICY category_update ON category FOR UPDATE
    USING (owner_id = pw_uid() AND NOT is_system) WITH CHECK (owner_id = pw_uid() AND NOT is_system);
CREATE POLICY category_delete ON category FOR DELETE USING (owner_id = pw_uid() AND NOT is_system);

ALTER TABLE tag ENABLE ROW LEVEL SECURITY;
ALTER TABLE tag FORCE ROW LEVEL SECURITY;
CREATE POLICY tag_read   ON tag FOR SELECT USING (owner_id = pw_uid() OR pw_tag_visible(id));
CREATE POLICY tag_insert ON tag FOR INSERT WITH CHECK (owner_id = pw_uid());
CREATE POLICY tag_update ON tag FOR UPDATE USING (owner_id = pw_uid()) WITH CHECK (owner_id = pw_uid());
CREATE POLICY tag_delete ON tag FOR DELETE USING (owner_id = pw_uid());

ALTER TABLE entry_tag ENABLE ROW LEVEL SECURITY;
ALTER TABLE entry_tag FORCE ROW LEVEL SECURITY;
CREATE POLICY entry_tag_read   ON entry_tag FOR SELECT
    USING (pw_account_access(pw_entry_account(entry_id)) IS NOT NULL);
CREATE POLICY entry_tag_insert ON entry_tag FOR INSERT WITH CHECK (pw_can_write(pw_entry_account(entry_id)));
CREATE POLICY entry_tag_delete ON entry_tag FOR DELETE USING (pw_can_write(pw_entry_account(entry_id)));
