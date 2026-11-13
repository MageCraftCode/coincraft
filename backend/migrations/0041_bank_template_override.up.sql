-- Per-user overrides of the built-in bank-mail rules (ids come from bank_mail::rules::CATALOGUE, validated by the
-- API) and per-user mute of a shared AI pattern. No row = the built-in behaviour.
CREATE TABLE bank_template_override (
    owner_id            uuid NOT NULL REFERENCES app_user ON DELETE CASCADE,
    template_id         text NOT NULL CHECK (length(template_id) BETWEEN 1 AND 60),
    default_category_id uuid REFERENCES category ON DELETE SET NULL,
    ignore_to_review    boolean NOT NULL DEFAULT false,
    PRIMARY KEY (owner_id, template_id)
);
ALTER TABLE bank_template_override ENABLE ROW LEVEL SECURITY;
ALTER TABLE bank_template_override FORCE ROW LEVEL SECURITY;
CREATE POLICY bank_template_override_owner ON bank_template_override FOR ALL
    USING (owner_id = pw_uid())
    WITH CHECK (owner_id = pw_uid()
        AND (default_category_id IS NULL
             OR EXISTS (SELECT 1 FROM category c WHERE c.id = default_category_id AND c.owner_id = pw_uid())));

-- A user switching off a shared pattern only for themselves; the pattern row itself stays untouched.
CREATE TABLE bank_pattern_disabled (
    owner_id   uuid NOT NULL REFERENCES app_user ON DELETE CASCADE,
    pattern_id uuid NOT NULL REFERENCES bank_pattern ON DELETE CASCADE,
    PRIMARY KEY (owner_id, pattern_id)
);
ALTER TABLE bank_pattern_disabled ENABLE ROW LEVEL SECURITY;
ALTER TABLE bank_pattern_disabled FORCE ROW LEVEL SECURITY;
CREATE POLICY bank_pattern_disabled_owner ON bank_pattern_disabled FOR ALL
    USING (owner_id = pw_uid())
    WITH CHECK (owner_id = pw_uid() AND EXISTS (SELECT 1 FROM bank_pattern p WHERE p.id = pattern_id));

REVOKE ALL ON bank_template_override, bank_pattern_disabled FROM coincraft_app;
GRANT SELECT, INSERT, UPDATE, DELETE ON bank_template_override, bank_pattern_disabled TO coincraft_app;
