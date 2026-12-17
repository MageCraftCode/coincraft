# Foreign currencies

Accounts are in colones, dollars or euros. Reports convert everything into your main currency with the exchange rate of each day; an entry on a day without a rate is flagged under the movement table until one exists. Admins set the rate source and can type a day's rate by hand (see [Administration](admin.md)).

## Card purchases in another currency
A card can be charged in a currency the account does not use, say a purchase in dollars on a card you tied to a colones account. The bank email carries the foreign amount, not what the bank finally took, so CoinCraft does not book it by itself:

1. The item waits in [Review](review.md), tab *Unassigned account* (the tab also holds cards without any account; this one already has its *Target account*, shown on the card). Its field is *Amount charged in CRC* (or the account's currency). **No entry exists yet, so no alert and no notice is sent yet**; the item waits in the *Unassigned account* tab (the Review count on the menu may not include it, so look there).
2. Enter **the amount charged** in the account currency (it is on your card statement). The field is pre-filled with a **suggestion**: the foreign amount converted with a stored exchange rate (the screen shows the rate and its date, for example `Suggested with the BCCR rate of 10/11/26`: it is the most recent stored rate on or before the purchase day, however old, so check the date; the wording says BCCR even for a rate an admin typed). Reference rates exist for GBP, JPY, CHF, CAD, MXN, SEK, KRW, GTQ, HNL, NIO, DKK, NOK, ARS, COP and BRL once the central bank (BCCR) source is set up (see [Administration](admin.md)); USD and EUR use the instance's USD and EUR rates. If no rate exists, or the currency is not one of those (AUD, CNY, PLN, TRY...), the field is empty and you type the statement figure; the original currency and amount are still stored. Each such purchase needs its own confirmation; there is no bulk accept.
3. Press *Create movement*. The entry is booked in the account currency and keeps the original foreign amount: a CRC, USD or EUR charge is editable like any other (see below), another currency such as GBP is shown read-only as *Original*. With [alerts on every transaction](notifications.md#alert-on-every-transaction) on, the alert fires **once, at this moment**, with the confirmed amount in the account currency.

![A dollar purchase waiting in Review: the suggested colones amount, the rate used and the Create movement button. The detail panel on the right belongs to another item of the month and can be ignored](../images/review-foreign.png)

The suggestion is only a convenience: prefer the statement figure, which includes the bank's own spread and fees. At the wizard step that assigns cards to accounts, such a card shows the hint "Purchases in X: you confirm the amount in Y in Review". The reference currencies are only used for this suggestion, never to create accounts in those currencies.

## Choosing the currency of an expense or income
In the expense and income form the currency next to the amount is a button. It starts as the account's currency and works as always. Pick another one (CRC, USD or EUR) and you type the amount **as it was charged**; a card under it, *In your account*, shows what is recorded in the account's currency:

- The amount is calculated with the exchange rate of the entry's date, and the line under it says the rate (colones per 1 unit of the foreign currency), its date and its source (BCCR, Hacienda, JSON API or *manual*, as stored for that day). A day without a rate (weekends, holidays) uses the latest earlier day with one, and says which. Going to colones the higher of buy and sell is used; coming from colones, the lower.
- Changing the date, the account or the typed amount recalculates it.
- **Correct it** if your bank's rate differs: type the real figure in the card. It is marked *Corrected*, shows the effective rate (derived from both amounts), keeps the typed amount untouched and is kept when you change the date or the account; *Recalculate* offers the calculated value again.
- With no rate for the date or earlier, or a pair the app cannot convert (euros with dollars), the form says so and you type the account amount.

Saving stores the account amount (balances, budgets and graphs use it) and keeps the typed amount and currency as the entry's original. An entry with an original opens showing its account amount and an *Original* row; choose the same currency again to see and edit both amounts. A saved amount is **kept** when you change the date or the account; it changes only if you change the typed amount or press *Recalculate*, which uses the rate of the entry's date. Choosing the account's currency again removes the original.

Installments, split entries and recurring entries stay in the account's currency: the currency button is locked with the reason, and choosing another currency in the form locks those options. Splitting an entry that has an original, or turning it into installments, drops the original. Transfers already have a sent and a received amount.
