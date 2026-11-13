DROP TABLE delivery;
DROP TABLE push_subscription;
DROP TABLE notification_channel;
DROP TABLE notification;
DROP INDEX entry_remind_due;
ALTER TABLE entry DROP COLUMN remind_at, DROP COLUMN reminded_at;
ALTER TABLE app_user DROP COLUMN monthly_report;
ALTER TABLE account DROP COLUMN limit_below, DROP COLUMN limit_epoch;
