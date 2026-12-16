-- Budget sharing (issue #27, part 2): the owner grants another user a read-only view of one budget.
--
-- A grant never gives access to the budget tables, nor to entry, account, category or tag rows. The
-- recipient's request reads only its own budget_share row, asks pw_budget_owner() who owns the budget,
-- and the server computes the budget under the owner's identity (db::act_as), keeping aggregates and the
-- ids of entries on accounts the recipient can see; the entries themselves are read back under the
-- recipient's own identity. The counted-rows rule stays the single one in `budgets::counted`.
CREATE TABLE budget_share (
    budget_id  uuid NOT NULL REFERENCES budget ON DELETE CASCADE,
    user_id    uuid NOT NULL REFERENCES app_user ON DELETE CASCADE,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (budget_id, user_id)
);
CREATE INDEX budget_share_user ON budget_share (user_id);

ALTER TABLE budget_share ENABLE ROW LEVEL SECURITY;
ALTER TABLE budget_share FORCE ROW LEVEL SECURITY;
-- The recipient sees their own row; the owner sees every row of their budgets (the EXISTS goes through
-- budget's own owner-only policy). No UPDATE policy: a grant is created or removed, never changed.
CREATE POLICY budget_share_read ON budget_share FOR SELECT
    USING (user_id = pw_uid() OR EXISTS (SELECT 1 FROM budget b WHERE b.id = budget_id));
CREATE POLICY budget_share_insert ON budget_share FOR INSERT
    WITH CHECK (user_id <> pw_uid() AND EXISTS (SELECT 1 FROM budget b WHERE b.id = budget_id));
-- The recipient may drop their own grant (leave); the owner may revoke any.
CREATE POLICY budget_share_delete ON budget_share FOR DELETE
    USING (user_id = pw_uid() OR EXISTS (SELECT 1 FROM budget b WHERE b.id = budget_id));

-- The owner of a budget the caller holds a grant on, else NULL. It answers only for the caller's own
-- pw_uid() and for an enabled owner, and returns nothing but that id.
CREATE FUNCTION pw_budget_owner(bud uuid) RETURNS uuid
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = public, pg_temp AS $$
    SELECT b.owner_id FROM budget b
    JOIN budget_share s ON s.budget_id = b.id AND s.user_id = pw_uid()
    JOIN app_user o ON o.id = b.owner_id AND NOT o.disabled
    WHERE b.id = bud
$$;
GRANT SELECT ON budget, budget_share TO coincraft_rls;
ALTER FUNCTION pw_budget_owner(uuid) OWNER TO coincraft_rls;
REVOKE ALL ON FUNCTION pw_budget_owner(uuid) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION pw_budget_owner(uuid) TO coincraft_app;
