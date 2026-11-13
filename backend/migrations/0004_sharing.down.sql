DROP TRIGGER IF EXISTS user_system_categories ON app_user;
DROP TABLE IF EXISTS entry_tag, entry, tag, category, account_share, account;
DROP FUNCTION IF EXISTS pw_user_system_categories(), pw_entry_tag_check(), pw_entry_check(),
    pw_tag_visible(uuid), pw_category_visible(uuid), pw_entry_account(uuid), pw_can_write(uuid),
    pw_account_access(uuid), pw_uid();
ALTER TABLE app_user DROP COLUMN IF EXISTS display_name;
