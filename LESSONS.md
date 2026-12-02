# Lessons

Hard-won rules. Add one when a bug teaches something a test alone would not.

1. sqlx checksums only a migration's up file: editing an applied migration's `.down.sql` does
   not break `migrate run` (used once for 0007 down; up files stay forward-only). A DELETE in a
   down file on a FORCE RLS table needs `SET LOCAL row_security = off`, or a non-superuser
   owner silently deletes nothing.
2. A "reload from the server after a failure" step must carry a generation guard: a move made while
   the reload GET is in flight bumps the counter, and the stale response is dropped instead of
   overwriting the newer optimistic state (`orderSaver`'s `isCurrent`).
3. e2e data is seeded from a pinned Costa Rica clock, never from `now()` or the UTC date: on day 1 of the month and
   between 00:00 and 06:00 local time the UTC and local dates differ, and specs that passed all month broke
   (account-edit, bell, offline-read, resumen, reminder). Relaxing an assertion for that day hides bugs; seed a
   fixed date instead.
4. The dev database (127.0.0.1:5433) and the e2e ports (8088, 18098, 18099) are shared by every session. Run one
   e2e or `just check` at a time, check `ss -ltn` first and announce start and end. Never wait on a process with
   `pgrep -f`: it matches its own parent shell and deadlocks.
5. Users left in the dev DB slow down specs: the e2e setup removes only `e2e-%` users, and a few hundred stale
   `qa%` users made the admin Users table slow enough for `admin_fx_panel` to time out. Delete leftover QA users
   after a run. Before calling a spec flaky, rerun it alone and on `main`; a pass in isolation does not prove it
   is fixed.
