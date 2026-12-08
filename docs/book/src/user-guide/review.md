# Review

Open Review from the main navigation. It is the queue for bank-mail items that need you: no account mapped yet, ambiguous, or not booked automatically. For each item you can assign an account, create the entry (adjusting category and amount), or dismiss it. "See the N emails" filters the list to the emails behind a pattern, and the side panel lets you regenerate a parser from them. Deleting a pattern shared with everyone asks for confirmation. Agents can read the queue and accept or recategorize items through [MCP](agents-mcp.md).

The tabs: **To review** (booked from a mail, waiting for you to accept or change the category), **Not understood** (a mail from a supported bank no parser recognised: create the movement by hand or ignore it), **Unassigned account** (a card without a CoinCraft account, or a foreign-currency purchase waiting for its amount), **To decide** (mails that disagree about the account, or fit several planned charges) and **Ignored**.

The number on **Review** in the sidebar is the sum of the numbers on the first four tabs, so it is what you can act on now. **To review** only counts the selected period, accounts you have not hidden and accounts you can edit (view-only entries are listed but not counted). When more entries wait elsewhere, two lines under the tabs (on every tab) say so. *N more to review in other periods* has a **Show** button: it switches the period to a custom range from the oldest to the newest of those entries and opens **To review**; if they span more than about 13 months, the range ends at the newest and the rest stay on the line for the next **Show**. *N more in hidden accounts* has a **Show** button that only opens the period and accounts panel, so you can turn the accounts on; it changes nothing by itself. Entries in accounts shared with you as view only are listed under their own heading after the rest. **Ignored** mails and the "before the start date" lists are not counted. Each queue counts at most 200 mails, like its list.

SINPE, transfer, account-movement and card-payment emails that are not read automatically appear in **Not understood**. Create the movement by hand there, or build a private pattern for your bank's domain as described in [Bank-mail import](bank-mail.md).

![The Review queue in a wide window: the list on the left and the selected item with its category choices on the right](../images/review.png)

Items booked from a mail in another currency than the account wait under *Unassigned account* until you confirm the amount charged, see [Foreign currencies](foreign-currency.md). On a phone the list is one column and each row has its own **Change** and **Accept** buttons:

![Review on a phone](../images/mobile-review.png)
