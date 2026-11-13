# Delete your data

Settings, Profile ends with a **Danger zone**. Every action asks for your password, a code from your authenticator when [two-factor](two-factor.md) is on (a recovery code works too) and a typed confirmation word: `ELIMINAR` (shown in the dialog, in either language) or, for one account, the account's exact name. Nothing is deleted before you confirm, and each runs as a single operation: it either completes or changes nothing.

![The Danger zone card at the end of the Profile tab](../images/purge-zone.png)

| Action | Deletes | Keeps |
|---|---|---|
| **Delete all my movements** | Every expense, income, transfer (planned ones included), installment plan and attachment of your accounts. | Accounts (each goes back to its initial balance), categories, tags, budgets, recurring rules, categorisation rules and the bank import. There is no way to delete only a date range or one import batch. |
| **Delete this account's movements** (Settings, Accounts, the account; owner only) | The movements, installments and attachments of that one account. | The account, your other accounts (including the other side of transfers with it), categories, tags and budgets. |
| **Delete my user** | Your user and everything it owns: accounts, movements, categories, tags, budgets, rules, tokens, sessions and the bank import. You are signed out. **Accounts you own and share are deleted for the people you share them with too: your partner loses that history.** | Nothing of yours. |

![The confirmation dialog of Delete all my movements: what is deleted, what is kept, password and typed word](../images/purge-dialog.png)

Things to know:
- **Make a copy first.** The dialogs offer **Download export first**: a ZIP with CSV files and attachments, listed on the Export page for 30 days. Deleting your user removes that list too, so save the ZIP to your computer before confirming.
- **Credentials go as well.** Deleting a user also deletes the credentials stored for it (mail app password, SMTP, Telegram, import and AI keys).
- **Backups keep old data.** Backups taken before the deletion still contain it; to wipe an entire instance, stop it, `docker compose down -v` and delete the secrets directory and any backups.
- **Before deleting your user, tell your partner.** There is no transfer of ownership today: if you share an account, either keep your user or ask the partner to export what they need first (Export, ZIP or CSV).
- **Shared accounts.** People you share an account with stop seeing the deleted movements, and deleting your user removes your shared accounts for them too. The dialog lists who is affected. Accounts others share with you are only removed from your list.
- **Bank mail.** Mails already booked are remembered, so the import never brings a purged movement back.
- **The only administrator** cannot delete their own user: create another admin first (see [Operations](../operations.md#password-reset-and-lockouts)).
