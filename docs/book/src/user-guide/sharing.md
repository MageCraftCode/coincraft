# Sharing

Sharing is per **account** or per **budget** (read-only, see [Sharing a budget](#sharing-a-budget)).

Open the account (Settings, Accounts, then the account) and use its sharing section: enter the other user's email and choose the permission. The owner of an account can share it with another user of the same CoinCraft instance as **read** (view only) or **write** (can add and edit entries), and revoke it at any time. The other person must already have an account: an admin invites them first (Settings, admin section). Sharing is enforced by the server and the database, not only by the interface.

## What the other person sees
- Entries of a shared account show in the other person's lists, Overview and graphs. They are shown with the **viewer's own** categories and tags, matched by name (case-insensitive); an entry whose category the viewer does not have shows under a built-in "Shared" category, labelled with the owner's name for it. Tags with no match are hidden. A person with write access picks from their own categories; on the owner's side the entry maps back by name the same way, so keep matching names. A partner who starts with no categories sees everything under "Shared" until they create categories with the same names. Because invitation links use `COINCRAFT_PUBLIC_URL`, on a LAN-only install the partner's phone must resolve and trust that name before the link opens (see [Install](../install.md#home-or-lan-only-setups-no-public-domain)).
- Nothing else of the owner's is visible: other accounts, budgets and settings stay private, except a budget you share on purpose.

Example for a couple: the owner creates a joint account "Household" and shares it with the partner with **write** access; each keeps a personal account. Both add household spending to "Household", each with their own categories.

There is no ownership transfer: if the owner deletes their user, the shared account and its history disappear for everyone ([Delete your data](danger-zone.md)). Export first.

Everyone who can see a shared account, read-only people included, gets the per-transaction alert for it if they switched it on, on their own channels; the owner cannot see or control where those go.

## Sharing a budget
Open the budget's form (the pencil on Budgets) and use **Sharing**: enter the email of an existing user and press **Add person**; **Remove** revokes at once. Only the owner can share, change or delete a budget, and the person it is shared with can only look at it, or press **Stop receiving** on the card to drop it from their own page (the owner can share it again). Sharing and revoking need a signed-in session: API and MCP tokens cannot do either, but a token with read scope sees the budgets shared with its user, read-only, exactly as that user does. You cannot share with yourself, and an unknown email shows an error under the field.

The person sees the budget on their Budgets page with a "Shared by <name>" chip (the owner's display name, or "another user" when they set none; never their email, except the owner's name label on entries from accounts shared with you, which falls back to the part of their email before the @ when no name is set), the same bar and totals you see (in your currency), the expense list, the daily chart and the history, with the same period (every month, a date range or chosen months). Expenses on accounts they can already see are listed one by one. Expenses on accounts they cannot see are **not** listed: one line gives their count and sum, with no dates, descriptions or account names, but they are counted in the bar, the chart and the history. So sharing a budget tells the person how much you spent in that category per day and per month, including on your private accounts. The budget's category is yours; they do not need it. Their overall total card includes budgets shared with them, converted to their main currency.
