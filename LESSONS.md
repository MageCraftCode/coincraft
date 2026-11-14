# Lessons

Hard-won rules. Add one when a bug teaches something a test alone would not.

1. sqlx checksums only a migration's up file: editing an applied migration's `.down.sql` does
   not break `migrate run` (used once for 0007 down; up files stay forward-only). A DELETE in a
   down file on a FORCE RLS table needs `SET LOCAL row_security = off`, or a non-superuser
   owner silently deletes nothing.
