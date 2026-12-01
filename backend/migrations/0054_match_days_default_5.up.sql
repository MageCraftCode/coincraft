-- New rules default to a 5-day margin (was 3); existing rules keep theirs.
ALTER TABLE recurrence_rule ALTER COLUMN match_days SET DEFAULT 5;
