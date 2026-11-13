-- M11e: how the account holder's name appears in bank mails (comma-separated variants), always hidden from the
-- assistant. A plain per-user setting; the display name on app_user is hidden too.
CREATE TABLE bank_holder_name (
    owner_id uuid PRIMARY KEY REFERENCES app_user ON DELETE CASCADE,
    names    text NOT NULL CHECK (length(names) <= 300)
);
ALTER TABLE bank_holder_name ENABLE ROW LEVEL SECURITY;
ALTER TABLE bank_holder_name FORCE ROW LEVEL SECURITY;
CREATE POLICY bank_holder_name_owner ON bank_holder_name FOR ALL
    USING (owner_id = pw_uid()) WITH CHECK (owner_id = pw_uid());
REVOKE ALL ON bank_holder_name FROM coincraft_app;
GRANT SELECT, INSERT, UPDATE, DELETE ON bank_holder_name TO coincraft_app;
