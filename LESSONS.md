# Lessons

Hard-won rules. Add one when a bug teaches something a test alone would not.

1. sqlx checksums only a migration's up file: editing an applied migration's `.down.sql` does
   not break `migrate run` (used once for 0007 down; up files stay forward-only). A DELETE in a
   down file on a FORCE RLS table needs `SET LOCAL row_security = off`, or a non-superuser
   owner silently deletes nothing.
2. A "reload from the server after a failure" step must carry a generation guard: a move made while
   the reload GET is in flight bumps the counter, and the stale response is dropped instead of
   overwriting the newer optimistic state (`orderSaver`'s `isCurrent`).
