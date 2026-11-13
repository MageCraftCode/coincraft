-- Admin users: last sign-in, two notices for an ownership transfer, and the transfer itself.
ALTER TABLE app_user ADD COLUMN last_login_at timestamptz;

ALTER TABLE notification DROP CONSTRAINT notification_kind_check,
    ADD CONSTRAINT notification_kind_check CHECK (kind IN
        ('reminder','account_below_limit','job_paused','report_ready','fx_failing','recurring_created','budget_80','budget_100','mail_paused','password_reset','email_changed','entry_created','totp_disabled','accounts_received','accounts_moved'));

-- Moves accounts from `src` to `dst`. RLS cannot express this (an account update must keep the caller as
-- owner), so it is one SECURITY DEFINER function, owned by coincraft_rls (BYPASSRLS, like every pw_ helper)
-- with exactly the write grants below, and gated on the caller being an active admin (pw_is_admin(), the
-- caller's own pw_uid()). The app role cannot use those grants any other way.
-- Everything the move touches is done here, in the caller's transaction:
--  * the accounts change owner; the new owner's own share row on them goes (an owner needs none); other shares stay;
--  * entries and recurring rules keep their data but use the NEW owner's categories and tags, matched by
--    name (a system category maps to the system one), created when missing, because the entry triggers
--    (0008, 0015) require them to belong to the account owner;
--  * the old owner's bank-mail account mappings to these accounts go (their mail must not book there).
-- Returns the number of accounts moved. Errors carry a stable message the API maps: account_not_owned,
-- target_unavailable.
CREATE FUNCTION pw_admin_transfer_accounts(src uuid, dst uuid, accts uuid[]) RETURNS integer
LANGUAGE plpgsql VOLATILE SECURITY DEFINER SET search_path = public, pg_temp AS $$
DECLARE
    want int := (SELECT count(DISTINCT a) FROM unnest(accts) a);
    c record; t record; mapped uuid; moved int; srcs uuid[] := '{}'; dsts uuid[] := '{}';
BEGIN
    IF NOT pw_is_admin() THEN
        RAISE EXCEPTION 'admin only' USING ERRCODE = '42501';
    END IF;
    IF src = dst OR NOT EXISTS (SELECT 1 FROM app_user WHERE id = dst AND NOT disabled) THEN
        RAISE EXCEPTION 'target_unavailable' USING ERRCODE = 'P0001';
    END IF;
    IF want = 0 THEN
        RAISE EXCEPTION 'account_not_owned' USING ERRCODE = 'P0001';
    END IF;
    -- Row locks in id order serialize two transfers of the same account; the owner filter makes the loser find nothing.
    PERFORM 1 FROM account WHERE id = ANY (accts) ORDER BY id FOR UPDATE;
    UPDATE account SET owner_id = dst WHERE id = ANY (accts) AND owner_id = src;
    GET DIAGNOSTICS moved = ROW_COUNT;
    IF moved <> want THEN
        RAISE EXCEPTION 'account_not_owned' USING ERRCODE = 'P0001';
    END IF;
    DELETE FROM account_share WHERE account_id = ANY (accts) AND user_id = dst;
    -- Only the old owner's own bank-mail mappings: a person the account is shared with keeps theirs.
    DELETE FROM account_map WHERE account_id = ANY (accts) AND owner_id = src;

    FOR c IN SELECT DISTINCT k.id, k.name, k.kind, k.is_system, k.icon, k.color FROM category k
             WHERE k.id IN (SELECT category_id FROM entry WHERE account_id = ANY (accts) AND category_id IS NOT NULL
                            UNION SELECT category_id FROM recurrence_rule WHERE account_id = ANY (accts) AND category_id IS NOT NULL)
    LOOP
        SELECT d.id INTO mapped FROM category d WHERE d.owner_id = dst AND d.kind = c.kind
            AND CASE WHEN c.is_system THEN d.is_system ELSE lower(d.name) = lower(c.name) END
        ORDER BY d.is_system DESC LIMIT 1;
        IF mapped IS NULL THEN
            INSERT INTO category (owner_id, name, kind, icon, color) VALUES (dst, c.name, c.kind, c.icon, c.color)
            RETURNING id INTO mapped;
        END IF;
        UPDATE entry SET category_id = mapped WHERE account_id = ANY (accts) AND category_id = c.id;
        UPDATE recurrence_rule SET category_id = mapped WHERE account_id = ANY (accts) AND category_id = c.id;
    END LOOP;

    FOR t IN SELECT DISTINCT g.id, g.name FROM tag g
             WHERE g.id IN (SELECT et.tag_id FROM entry_tag et JOIN entry e ON e.id = et.entry_id WHERE e.account_id = ANY (accts)
                            UNION SELECT unnest(tag_ids) FROM recurrence_rule WHERE account_id = ANY (accts))
    LOOP
        SELECT d.id INTO mapped FROM tag d WHERE d.owner_id = dst AND lower(d.name) = lower(t.name);
        IF mapped IS NULL THEN
            INSERT INTO tag (owner_id, name) VALUES (dst, t.name) RETURNING id INTO mapped;
        END IF;
        INSERT INTO entry_tag (entry_id, tag_id)
            SELECT et.entry_id, mapped FROM entry_tag et JOIN entry e ON e.id = et.entry_id
            WHERE e.account_id = ANY (accts) AND et.tag_id = t.id
        ON CONFLICT DO NOTHING;
        DELETE FROM entry_tag et USING entry e WHERE e.id = et.entry_id AND e.account_id = ANY (accts) AND et.tag_id = t.id;
        srcs := srcs || t.id;
        dsts := dsts || mapped;
    END LOOP;
    -- Each rule's whole tag list is rewritten in one statement (the rule trigger checks the list as a whole);
    -- ids that no longer exist in `tag` are not in the map and drop out.
    UPDATE recurrence_rule r SET tag_ids = COALESCE((
            SELECT array_agg(DISTINCT dsts[g.i]) FROM unnest(r.tag_ids) AS x(id)
            JOIN generate_subscripts(srcs, 1) AS g(i) ON srcs[g.i] = x.id), '{}')
    WHERE r.account_id = ANY (accts) AND cardinality(r.tag_ids) > 0;
    RETURN want;
END $$;
GRANT SELECT ON recurrence_rule, account_map TO coincraft_rls;
GRANT UPDATE (owner_id) ON account TO coincraft_rls;
GRANT DELETE ON account_share, account_map TO coincraft_rls;
GRANT INSERT ON tag TO coincraft_rls;
GRANT INSERT, DELETE ON entry_tag TO coincraft_rls;
GRANT UPDATE (category_id) ON entry TO coincraft_rls;
GRANT UPDATE (category_id, tag_ids) ON recurrence_rule TO coincraft_rls;
ALTER FUNCTION pw_admin_transfer_accounts(uuid, uuid, uuid[]) OWNER TO coincraft_rls;
REVOKE ALL ON FUNCTION pw_admin_transfer_accounts(uuid, uuid, uuid[]) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION pw_admin_transfer_accounts(uuid, uuid, uuid[]) TO coincraft_app;
