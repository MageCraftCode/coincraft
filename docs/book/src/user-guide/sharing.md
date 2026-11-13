# Sharing

Sharing is per **account**. Budgets are not shared: each person keeps their own, so a couple tracks joint spending by sharing the account that holds it.

Open the account (Settings, Accounts, then the account) and use its sharing section: enter the other user's email and choose the permission. The owner of an account can share it with another user of the same CoinCraft instance as **read** (view only) or **write** (can add and edit entries), and revoke it at any time. The other person must already have an account: an admin invites them first (Settings, admin section). Sharing is enforced by the server and the database, not only by the interface.

## What the other person sees
- Entries of a shared account show in the other person's lists, Overview and graphs. They are shown with the **viewer's own** categories and tags, matched by name (case-insensitive); an entry whose category the viewer does not have shows under a built-in "Shared" category, labelled with the owner's name for it. Tags with no match are hidden. A person with write access picks from their own categories; on the owner's side the entry maps back by name the same way, so keep matching names. A partner who starts with no categories sees everything under "Shared" until they create categories with the same names. Because invitation links use `COINCRAFT_PUBLIC_URL`, on a LAN-only install the partner's phone must resolve and trust that name before the link opens (see [Install](../install.md#home-or-lan-only-setups-no-public-domain)).
- Nothing else of the owner's is visible: other accounts, budgets and settings stay private.

Example for a couple: the owner creates a joint account "Household" and shares it with the partner with **write** access; each keeps a personal account. Both add household spending to "Household", each with their own categories.

There is no ownership transfer: if the owner deletes their user, the shared account and its history disappear for everyone ([Delete your data](danger-zone.md)). Export first.

Everyone who can see a shared account, read-only people included, gets the per-transaction alert for it if they switched it on, on their own channels; the owner cannot see or control where those go. Budgets are not shared, so a household budget means each person builds their own.
