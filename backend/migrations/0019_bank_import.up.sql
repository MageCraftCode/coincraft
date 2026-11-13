-- M11c: bank-mail import. Every table is owner-only; the mailbox password lives in `secret`
-- (kind imap_password, vault envelope encryption), never here.
ALTER TABLE notification DROP CONSTRAINT notification_kind_check,
    ADD CONSTRAINT notification_kind_check CHECK (kind IN
        ('reminder','account_below_limit','job_paused','report_ready','fx_failing','recurring_created','budget_80','budget_100','mail_paused'));

-- One source per user. No FK to `secret`: a password change replaces the row (new id), and that new id is
-- how a paused source learns the user fixed it (`paused_secret_id` <> current id).
CREATE TABLE mail_source (
    id               uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    owner_id         uuid NOT NULL UNIQUE REFERENCES app_user ON DELETE CASCADE,
    provider         text NOT NULL DEFAULT 'gmail' CHECK (provider IN ('gmail')),
    address          text NOT NULL CHECK (length(address) BETWEEN 3 AND 254),
    state            text NOT NULL DEFAULT 'setup' CHECK (state IN ('setup','dry_run','active','paused','disconnected')),
    paused_from      text CHECK (paused_from IN ('dry_run','active')),
    paused_secret_id uuid,
    since            date NOT NULL,
    last_run_at      timestamptz,
    last_ok_at       timestamptz,
    last_result      text CHECK (last_result IN ('ok','error')),
    last_error       text CHECK (last_error ~ '^[a-z_]{1,40}$'),
    created_at       timestamptz NOT NULL DEFAULT now(),
    CHECK ((state = 'paused') = (paused_from IS NOT NULL))
);

CREATE TABLE inbound_message (
    id          uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    owner_id    uuid NOT NULL REFERENCES app_user ON DELETE CASCADE,
    source_id   uuid NOT NULL REFERENCES mail_source ON DELETE CASCADE,
    x_gm_msgid  bigint NOT NULL,
    internal_date timestamptz NOT NULL,
    bank        text,
    template    text,
    outcome     text NOT NULL CHECK (outcome IN ('txn','ignored','unparsed','error')),
    reason      text CHECK (length(reason) <= 300),
    -- first ~300 chars of decoded text; no raw mail is stored
    excerpt     text NOT NULL DEFAULT '' CHECK (length(excerpt) <= 300),
    parsed      jsonb,
    occurred_at timestamptz,
    -- the money; stays NULL while waiting and after the user deletes the entry (booked_at tells which)
    entry_id    uuid REFERENCES entry ON DELETE SET NULL,
    booked_at   timestamptz,
    wait_reason text CHECK (wait_reason IN ('unmapped','currency_mismatch','ambiguous_accounts','ambiguous_mirror','unpaired_transfer')),
    -- msgids of the cluster an "ambiguous_accounts" message belongs to, so Review shows them together
    related     bigint[] NOT NULL DEFAULT '{}',
    flag        text CHECK (flag IN ('posible_duplicado','alerta_ambigua_tardia','pago_tarjeta_doble')),
    created_at  timestamptz NOT NULL DEFAULT now(),
    UNIQUE (owner_id, x_gm_msgid)
);
CREATE INDEX inbound_message_pending ON inbound_message (owner_id, occurred_at) WHERE outcome = 'txn' AND booked_at IS NULL AND flag IS NULL;
CREATE INDEX inbound_message_booked ON inbound_message (owner_id, occurred_at) WHERE booked_at IS NOT NULL;
CREATE INDEX inbound_message_entry ON inbound_message (entry_id);

CREATE TABLE account_map (
    id         uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    owner_id   uuid NOT NULL REFERENCES app_user ON DELETE CASCADE,
    bank       text NOT NULL CHECK (length(bank) BETWEEN 1 AND 40),
    hint_kind  text NOT NULL CHECK (hint_kind IN ('card','account')),
    digits     text NOT NULL CHECK (digits ~ '^[0-9]{1,12}$'),
    currency   text NOT NULL CHECK (currency IN ('CRC','USD')),
    account_id uuid NOT NULL REFERENCES account ON DELETE CASCADE,
    UNIQUE (owner_id, bank, hint_kind, digits, currency)
);
CREATE INDEX account_map_account ON account_map (account_id);

-- tag_ids has no FK: a deleted tag just matches nothing when the rule is applied.
CREATE TABLE bank_rule (
    id            uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    owner_id      uuid NOT NULL REFERENCES app_user ON DELETE CASCADE,
    merchant_norm text NOT NULL CHECK (length(merchant_norm) BETWEEN 1 AND 200),
    category_id   uuid REFERENCES category ON DELETE SET NULL,
    tag_ids       uuid[] NOT NULL DEFAULT '{}',
    origin        text NOT NULL CHECK (origin IN ('learned','manual')),
    hits          int NOT NULL DEFAULT 0,
    UNIQUE (owner_id, merchant_norm)
);

-- The money's idempotency link, and a fingerprint of the entry as imported: an Upgrade may replace an entry only
-- while the fingerprint still matches (no user change since import).
ALTER TABLE entry
    ADD COLUMN inbound_message_id uuid UNIQUE REFERENCES inbound_message ON DELETE SET NULL,
    ADD COLUMN import_sig text;

CREATE FUNCTION pw_entry_sig(ent uuid) RETURNS text
LANGUAGE sql STABLE AS $$
    SELECT md5(concat_ws('|', e.account_id, e.kind, e.amount, e.occurred_at, e.time_known, e.description,
                         e.category_id, e.foreign_category, e.review_state, e.remind_at, e.latitude, e.longitude,
                         (SELECT string_agg(t.tag_id::text, ',' ORDER BY t.tag_id) FROM entry_tag t WHERE t.entry_id = e.id),
                         (SELECT count(*) FROM entry s WHERE s.split_parent_id = e.id),
                         (SELECT count(*) FROM attachment a WHERE a.entry_id = e.id)))
    FROM entry e WHERE e.id = ent
$$;
-- SECURITY INVOKER: RLS applies to the caller; the owner is only the convention every pw_ function follows.
ALTER FUNCTION pw_entry_sig(uuid) OWNER TO coincraft_rls;
REVOKE ALL ON FUNCTION pw_entry_sig(uuid) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION pw_entry_sig(uuid) TO coincraft_app;

ALTER TABLE mail_source ENABLE ROW LEVEL SECURITY;
ALTER TABLE mail_source FORCE ROW LEVEL SECURITY;
CREATE POLICY mail_source_owner ON mail_source FOR ALL
    USING (owner_id = pw_uid()) WITH CHECK (owner_id = pw_uid());

ALTER TABLE inbound_message ENABLE ROW LEVEL SECURITY;
ALTER TABLE inbound_message FORCE ROW LEVEL SECURITY;
CREATE POLICY inbound_message_owner ON inbound_message FOR ALL
    USING (owner_id = pw_uid())
    WITH CHECK (owner_id = pw_uid()
        AND EXISTS (SELECT 1 FROM mail_source s WHERE s.id = source_id AND s.owner_id = pw_uid())
        AND (entry_id IS NULL OR EXISTS (SELECT 1 FROM entry e JOIN account a ON a.id = e.account_id
                                         WHERE e.id = entry_id AND a.owner_id = pw_uid())));

ALTER TABLE account_map ENABLE ROW LEVEL SECURITY;
ALTER TABLE account_map FORCE ROW LEVEL SECURITY;
CREATE POLICY account_map_owner ON account_map FOR ALL
    USING (owner_id = pw_uid())
    WITH CHECK (owner_id = pw_uid()
        AND EXISTS (SELECT 1 FROM account a WHERE a.id = account_id AND a.owner_id = pw_uid()));

ALTER TABLE bank_rule ENABLE ROW LEVEL SECURITY;
ALTER TABLE bank_rule FORCE ROW LEVEL SECURITY;
CREATE POLICY bank_rule_owner ON bank_rule FOR ALL
    USING (owner_id = pw_uid())
    WITH CHECK (owner_id = pw_uid()
        AND (category_id IS NULL OR EXISTS (SELECT 1 FROM category c WHERE c.id = category_id AND c.owner_id = pw_uid())));

REVOKE ALL ON mail_source, inbound_message, account_map, bank_rule FROM coincraft_app;
GRANT SELECT, INSERT, UPDATE, DELETE ON mail_source, inbound_message, account_map, bank_rule TO coincraft_app;

-- The job has no user: it lists the sources to run (ids only) and then works through `as_user(owner)`. Same shape
-- as pw_sweep_exports (0018), but a user session gets nothing: only a connection without app.user_id (the job) sees rows.
GRANT SELECT ON mail_source TO coincraft_rls;
CREATE FUNCTION pw_mail_sources_to_run() RETURNS TABLE (source_id uuid, owner uuid)
LANGUAGE plpgsql STABLE SECURITY DEFINER SET search_path = public, pg_temp AS $$
BEGIN
    IF pw_uid() IS NOT NULL THEN RETURN; END IF;
    RETURN QUERY SELECT s.id, s.owner_id FROM mail_source s WHERE s.state IN ('dry_run','active','paused');
END $$;
ALTER FUNCTION pw_mail_sources_to_run() OWNER TO coincraft_rls;
REVOKE ALL ON FUNCTION pw_mail_sources_to_run() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION pw_mail_sources_to_run() TO coincraft_app;
