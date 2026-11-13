-- Day of the month a user's financial month starts on (1 = calendar month). Capped at 28 so
-- every month has that day. Periods are derived from entry dates, so changing it re-buckets history.
ALTER TABLE app_user
    ADD COLUMN month_start_day smallint NOT NULL DEFAULT 1 CHECK (month_start_day BETWEEN 1 AND 28);
