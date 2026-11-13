DROP FUNCTION pw_admin_transfer_accounts(uuid, uuid, uuid[]);
REVOKE SELECT ON recurrence_rule, account_map FROM coincraft_rls;
REVOKE UPDATE (owner_id) ON account FROM coincraft_rls;
REVOKE DELETE ON account_share, account_map FROM coincraft_rls;
REVOKE INSERT ON tag FROM coincraft_rls;
REVOKE INSERT, DELETE ON entry_tag FROM coincraft_rls;
REVOKE UPDATE (category_id) ON entry FROM coincraft_rls;
REVOKE UPDATE (category_id, tag_ids) ON recurrence_rule FROM coincraft_rls;
DELETE FROM notification WHERE kind IN ('accounts_received', 'accounts_moved');
ALTER TABLE notification DROP CONSTRAINT notification_kind_check,
    ADD CONSTRAINT notification_kind_check CHECK (kind IN
        ('reminder','account_below_limit','job_paused','report_ready','fx_failing','recurring_created','budget_80','budget_100','mail_paused','password_reset','email_changed','entry_created','totp_disabled'));
ALTER TABLE app_user DROP COLUMN last_login_at;
