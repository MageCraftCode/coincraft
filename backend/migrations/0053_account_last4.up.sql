-- Optional last 4 digits (card or IBAN) and bank of an account: the bank-mail import uses them to find the account.
-- No RLS change: account already has it, and a column follows its table's policies.
ALTER TABLE account ADD COLUMN last4 text CHECK (last4 ~ '^[0-9]{4}$');
ALTER TABLE account ADD COLUMN bank text CHECK (length(bank) BETWEEN 1 AND 40);
