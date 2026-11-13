# Accounts, categories, tags

- **Accounts** (Settings, Accounts): each has a name and a currency (CRC, USD or EUR) and an *Initial balance* you enter when creating it, and a balance computed from that plus its entries and transfers. Accounts can carry a limit that raises an alert. The account's owner can also delete just that account's movements from its sheet ([Delete your data](danger-zone.md)).
- **Categories** (Settings, Categories): separate trees for expenses and incomes, with icons.
- **Tags**: free labels you attach to entries, independent of categories.
- **Rules**: automatic categorisation, for example by merchant text, applied to new entries.
- **Locations**: an entry can store the place where you added it (browser geolocation, only when you allow it); the Locations page shows them on a map.

## Adjusting a balance

To make an account match the bank, call `POST /api/accounts/{id}/adjust` (or the MCP tool `adjust_balance`, see Agents and MCP) with `target_balance` (negative for a card in debt), an optional `occurred_at` (not in the future) and `note` (default "Ajuste de saldo"), and an `idempotency_key`. CoinCraft writes one *adjustment* entry for the difference, or nothing when the balance already matches. Adjustments change the balance but are not counted as expenses or incomes in summaries, graphs or budgets, and send no entry alert. It needs owner or edit access; tokens need `entries:write`. There is no button in the app yet.
