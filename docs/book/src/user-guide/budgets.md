# Budgets and recurring

- **Budgets**: on the Budgets page press **New budget** and give a name, an expense **category**, a **monthly limit**, the accounts it counts (all by default) and whether to **carry the leftover** to the next month. While you pick the category, the form shows the median and the 6-month mean of what you spent there, to help choose a limit. The page shows spent against the limit and what remains (or by how much you are over) for the chosen month. A total card adds up all your budgets; two budgets on the same category each count the same expense, so the total includes it twice. When expenses in another currency were counted, the card names the rates used. Press **Show N expenses** under a budget's bar to list what it counted (each row opens the entry), followed by its daily spending and history. The pencil on a budget opens its form, where you can also delete it and use *Override carry* to correct the carried amount. You can share a budget read-only with another user from its form ([Sharing](sharing.md#sharing-a-budget)); budgets shared with you show a "Shared by" chip, have no pencil and count in your total card; API and MCP tokens with read scope list them too, read-only, and only a signed-in session can share or revoke. You get notices at 80 % and 100 % of the limit, for your own budgets.
- Budgets are measured per **financial month** ([Financial month start](financial-month.md)): if you change the start day they are simply measured against the new months; no budget or entry is changed.
- **Recurring entries**: mark an entry as repeating (daily, weekly, monthly and so on). It shows in Planning as upcoming, and a reminder notification can be sent before it is due.

## Pending recurring charges in the lists

With **Show planned** on, the Expenses, Incomes, and All movements pages show future-dated movements and upcoming recurring occurrences in a **Planned** block. Items appear by scheduled date within the selected period. Recurring rows show the frequency and a **Variable** chip when the amount follows the most recent occurrence.

Planned amounts contribute to the displayed period totals, budgets, graphs, Planning, and exports while the toggle is on. Turn it off for totals based on recorded activity. A budget can therefore show as over its limit on screen while no notice is sent, because the 80 % and 100 % notices count only what has happened. Account balances reflect activity booked to the account. Once an occurrence is recorded and due, the recorded movement appears in either view and the preview disappears. Tap a recurring preview to edit or delete its rule.

![The Planned block above the month's expenses, with a monthly recurring charge](../images/planned-block.png)

![Budgets with spent against limit for the month](../images/budgets.png)

Budgets follow your [financial month](financial-month.md). On a phone they are one column:

![Budgets on a phone](../images/mobile-budgets.png)
