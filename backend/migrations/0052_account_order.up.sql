-- Per-user order of the accounts the user sees (own and shared); same shape as hidden_accounts (0048).
-- No FK (array): ids of unshared or deleted accounts are harmless, unlisted accounts sort last.
ALTER TABLE app_user ADD COLUMN account_order uuid[] NOT NULL DEFAULT '{}';
