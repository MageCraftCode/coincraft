# Synthetic fixtures

These fixtures contain generated identifiers and values for parser and import tests.

## Recorded fixtures (`recorded/`)

Recorded from a real account, then anonymized in
memory by `coincraft-cli import-record`; only the anonymized output was written. Ids, account and tag
names, descriptions, markers and locations are synthetic; every amount has its own random factor
(0.5..1.5, OS-random seed, never stored); `joined` is a fixed date; only generic category names
(Other, Loans, Insurance, ...) are kept, the rest are `Category N`. Balances, counts and category sums are recomputed from the anonymized entries.

### Format notes

- `rate` and `main_rate` are entry-currency units per ONE account (resp. main) currency unit, so the account amount is `amount / rate`.
- Expense sums from `/categories/sums` are positive.
- `name_override` is `false` (not null/absent) when unset; categories also have type `system`.
