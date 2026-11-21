# CoinCraft sharing demo seeder

`seed-sharing-demo.py` is a Python-standard-library-only development utility for a
small account-sharing walkthrough. It is deliberately pinned to
`https://coincraft-local.home.arpa`; it refuses other origins, uses normal TLS
certificate validation, sends the required `Origin`, and does not follow redirects.
It is not a production or general-purpose account provisioning tool.

## Run

From the repository root, the default command is a dry run. It plans 18 fictitious
expenses and makes no HTTP requests or local state files:

```sh
python3 scripts/seed-sharing-demo.py
```

Apply with the local instance's authorized inviter credentials. Credential files
must be regular mode-`0600` files. The script never prints their contents, API
passwords, tokens, cookies, or response bodies:

```sh
python3 scripts/seed-sharing-demo.py --apply \
  --admin-email-file /path/to/admin-email \
  --admin-password-file /path/to/admin-password
```

Alternatively, an interactive operator can provide `--admin-email`; the password
is requested with hidden terminal input. The admin session is restricted to invite
creation and `/me`; all account and transaction writes use isolated ordinary demo
user sessions. Invites are accepted through the documented API, so neither demo
user is an administrator. The script does not bootstrap, reset, or write to the
inviter's ledger.

The generated demo login details are written locally to
`.hermes/offline-read/sharing-demo/credentials.txt` with mode `0600`; the state
directory is mode `0700`. The apply output gives the two synthetic email addresses
and the credential-file path, not passwords. Keep those files local and open the
credential file locally to sign in.

Rerun verification without admin credentials:

```sh
python3 scripts/seed-sharing-demo.py --verify
```

The JSON verification output is also saved to
`.hermes/offline-read/sharing-demo/verification.json` with mode `0600`. The same
state may be passed to `--apply` again: stable account and transaction
idempotency keys, saved IDs, and a process lock make the rerun reuse those exact
resources. The script detects unexpected state instead of changing or deleting
it. It has no cleanup mode.

## Dataset and dates

The two `example.test` users are standard users. User A owns the shared CRC bank
account and grants B `edit`. Both create two shared entries in each of the current
and preceding financial periods; together that is eight shared entries, four per
author. Each user has a separate private CRC bank account and creates three
preceding-period and two current-period entries there. Each user should see 13
entries (eight shared, five private), with four shared entries marked
`created_by_me`; neither can list or query the other's private account.

All descriptions are explicitly marked `DEMO` and use fictitious examples.
Amounts are exact decimal strings. The saved profile settings are explicitly
`America/Costa_Rica` and financial month start day `1`; the planner uses those
settings, UTC-aware instants, and a persisted anchor rather than the browser's
calendar. If the preceding-period/last-30-days intersection or elapsed current
period is empty, the seeder stops before any API mutation rather than changing
the requested date range.

An existing state's timestamps never slide forward: the demo data naturally ages
as time passes. A new state creates a new set of users and a fresh anchored
dataset; it does not move the old transactions. State and credential files are
intentionally private local artifacts under the ignored `.hermes` directory.
