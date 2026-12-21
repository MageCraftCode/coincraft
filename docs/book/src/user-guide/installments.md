# Installments

Installments (compras a plazos) split one purchase into monthly payments at **0 % interest**, the way many card promotions work. Each payment is a normal expense, so budgets, graphs and balances see it in the month it falls due.

![The new-expense dialog with Pay in installments switched on: 12 payments of 42,666.67, the last one 42,666.63](../images/installment-new.png)

On a phone the same dialog is one column:

![The new-expense dialog on a phone with installments switched on](../images/mobile-installment-new.png)

## Create a plan
1. Open **New entry** on the Expenses page, enter the **full purchase total**, account, category and date.
2. Switch on **Pay in installments** and pick from 2 to 60 payments (shortcuts for 3, 6, 12, 18 and 24). The dialog previews the result, for example `12 × ₡42,666.67 (last ₡42,666.63)`: the last payment absorbs the rounding, so the parts always add up to the total.
3. Save. Payment 1 is dated on the purchase date, the rest follow one per month (a day that does not exist, such as the 31st, moves to the end of that month). Future payments are **planned**, not spent: they show in [Planning](planning.md) and count in the month they fall due.

Converting uses the expense's amount as the **full purchase total**. Plans work on accounts in any currency (payments are in the account's currency). Your bank may also email every monthly charge; since CoinCraft creates the payments itself, such a mail may show up as an extra item in Review, so ignore or delete it if the payment is already planned.

Only one-off expenses can be paid in installments: not split entries, incomes or transfers. Amounts too small to divide into cents are refused.

An expense you already recorded (for example one imported from a bank email) can be converted: open it, choose **Convert to installments** and set the number of payments and the date of the first one. The entry becomes payment 1 and keeps its link to the bank email.

## Add a one-time commission

When creating a plan or converting an expense, enter the **purchase price before commission**. Select **Add commission** and enter either a fixed amount in the account currency or a percentage of the purchase price. Enter `3` for 3%. The percentage is applied once and rounded to cents, with exact half-cent ties going to the even cent.

For a purchase of 1,200 over 12 months, a fixed commission of 36 and a 3% commission both bring the total to 1,236.

- **Spread across installments** divides the combined total into 12 payments of 103.
- **All on first installment** divides the purchase price first. You pay 136 once and then 100 for each of the next 11 months.

Check the preview before saving. The last payment absorbs any rounding difference. The commission is included in the expenses in the purchase category. There is no separate fee entry. Clear **Add commission** for a fee-free plan. Commission terms cannot be changed after saving.

## Follow a plan
Every payment shows an `Installment 2/12` chip in the lists. Open any of them to see the plan card with the purchase price and commission (if any), total, what remains, a progress bar, the next and the last payment dates.

![The plan card of a 12-installment laptop purchase with Early payoff, Edit plan and Delete plan buttons](../images/installment-plan.png)

- **Edit plan** changes the description, category and tags of every payment at once.
- **Delete plan** removes all payments, past and future, and recalculates balances. A single payment cannot be deleted on its own; the app points you to the plan. Opening one payment lets you edit it, with one rule worth knowing: **changing its category also changes the category of the later payments of that plan** (the dialog says so). Payments already paid, the early-payoff expense and other plans are left alone. Editing any other field of a payment changes only that payment; use **Edit plan** to change all of them.

## Pay off early
**Early payoff** settles what is left in one go, including any unpaid commission. An upfront commission already paid is never charged again. Choose the payment date; the dialog shows what is already paid and what the future payments add up to. Confirming deletes the future payments and creates **one expense** for the remaining amount on that date, labelled `Early payoff 2/12`.

![The Early payoff dialog listing the paid part, the future part and the expense that will be created](../images/installment-payoff.png)

Changed your mind? Open the payoff expense and choose **Undo early payoff**: it is deleted and the remaining installments are created again.

## Notifications and agents
With [alerts on every transaction](notifications.md#alert-on-every-transaction) a new plan sends **one** message for the whole plan, not one per payment. [MCP agents](agents-mcp.md#tools) can convert an expense (`convert_to_installments`), pay a plan off and delete it; an API token needs `entries:write` and `budgets:write` for all three (the later payments are planned entries) and, for the last two, `delete` as well.
