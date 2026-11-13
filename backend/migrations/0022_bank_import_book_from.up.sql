-- Entries are booked only for mails whose local date is on or after this day (set when the source is activated).
ALTER TABLE mail_source ADD COLUMN book_from date;
