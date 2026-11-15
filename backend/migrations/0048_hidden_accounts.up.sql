-- Accounts the user switched off in the app: left out of totals, graphs and planning unless a request says otherwise.
-- No FK (array): ids of unshared or deleted accounts are harmless, the filter is NOT account_id = ANY.
ALTER TABLE app_user ADD COLUMN hidden_accounts uuid[] NOT NULL DEFAULT '{}';
