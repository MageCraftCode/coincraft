# Entries, transfers, splits

- **Expenses and incomes**: add from the Expenses or Incomes page. Set amount, account, category, tags, date, optional note and location. Amounts are exact decimals; the sign is handled for you.
- **Change the account**: open an expense or income and pick another of your accounts with the same currency (not for transfers, installments or splits). Balances follow; a planned entry that comes from a recurrence changes account on the recurrence instead.
- **Transfers** move money between two of your accounts, possibly in different currencies; they are not counted as spending or income.
- **Splits**: open an entry and split it into parts with different categories.
- **Delete**: open a movement and choose **Delete** (under **Show more** for expenses, incomes, adjustments and split parts); the app asks first. Deleting a transfer removes it from the accounts you can edit; deleting a part removes the whole split. Installments are deleted from their plan. Not available offline or on view-only accounts.
- **Attachments**: up to 10 files per entry, 10 MiB each (receipts as images or PDF).
- **Other currencies**: reports convert with the daily exchange rate. Admins can set a day's rate manually.
- **Installments**: split a purchase into 0 % monthly payments, see [Installments](installments.md).
- **Delete in bulk**: only all movements or one account's movements, see [Delete your data](danger-zone.md).

![The Expenses page: a donut by category and the list grouped by day](../images/expenses.png)

![Expenses on a phone](../images/mobile-expenses.png)

## Add from the "+" button

A short tap on **+** adds the kind of the page you are on (an expense on Expenses, an income on Incomes). Press and hold it, right-click it, or press `Shift+Enter` or the up arrow with the button focused, to choose **Transfer**, **Income** or **Expense**. The page's own kind sits closest to the button, marked "Default here". **Transfer** needs two accounts you can write to (not archived, not view-only); with fewer it is disabled and says why.

On small screens the button sits on the right by default; Settings lets you move it to the left.

## Recurring transfers

In the transfer form tick **Repeat** to move money on a schedule (frequency, every N, optional end date). The date you pick is the first occurrence. A recurring transfer sends a fixed amount from the source account; if the two accounts have different currencies, the received amount is converted on each occurrence with the exchange rate of that day (one of the two accounts must be in colones). Both accounts must have the same owner.

Each occurrence is created on its day as an ordinary transfer (both legs), and waits in [Planning](planning.md) to be confirmed: for a different-currency transfer you can correct the received amount while confirming. Running the job twice never creates a date twice. Deleting the recurrence keeps the transfers already made; deleting one occurrence deletes both of its legs.
