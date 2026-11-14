# Review

Open Review from the main navigation. It is the queue for bank-mail items that need you: no account mapped yet, ambiguous, or not booked automatically. For each item you can assign an account, create the entry (adjusting category and amount), or dismiss it. "See the N emails" filters the list to the emails behind a pattern, and the side panel lets you regenerate a parser from them. Deleting a pattern shared with everyone asks for confirmation. Agents can read the queue and accept or recategorize items through [MCP](agents-mcp.md).

The tabs: **To review** (booked from a mail, waiting for you to accept or change the category), **Not understood** (a mail from a supported bank no parser recognised: create the movement by hand or ignore it), **Unassigned account** (a card without a CoinCraft account, or a foreign-currency purchase waiting for its amount), **To decide** (ambiguous pairings, such as a transfer that may mirror another movement) and **Ignored**.

SINPE, transfer, account-movement and card-payment emails that are not read automatically appear in **Not understood**. Create the movement by hand there, or build a private pattern for your bank's domain as described in [Bank-mail import](bank-mail.md).

![The Review queue in a wide window: the list on the left and the selected item with its category choices on the right](../images/review.png)

Items booked from a mail in another currency than the account wait under *Unassigned account* until you confirm the amount charged, see [Foreign currencies](foreign-currency.md). On a phone the list is one column and each row has its own **Change** and **Accept** buttons:

![Review on a phone](../images/mobile-review.png)
