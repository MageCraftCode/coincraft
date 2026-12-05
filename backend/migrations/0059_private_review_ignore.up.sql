-- A literal ignore rule belongs to its creator, including when another user is an admin.
ALTER TABLE bank_pattern ADD CONSTRAINT bank_pattern_review_ignore_private
    CHECK (NOT (pattern ? 'exact_subject') OR (NOT shared AND jsonb_typeof(pattern->'exact_subject') = 'string'));

CREATE POLICY bank_pattern_review_ignore_owner ON bank_pattern AS RESTRICTIVE FOR ALL
    USING (NOT (pattern ? 'exact_subject') OR created_by = pw_uid())
    WITH CHECK (NOT (pattern ? 'exact_subject') OR created_by = pw_uid());

CREATE UNIQUE INDEX bank_pattern_review_ignore_unique
    ON bank_pattern (created_by, domain, ((pattern->>'exact_subject') COLLATE "C"))
    WHERE pattern ? 'exact_subject';
