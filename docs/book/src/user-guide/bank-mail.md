# Bank-mail import

CoinCraft reads your bank's notification emails (read-only, over IMAP) and turns them into entries.
Supported banks: **BAC**, **Banco Nacional**, **Davivienda**, **DAVIbank / Scotiabank Costa Rica**, and **Promerica**. Banco Nacional digital vouchers and Davivienda authorization emails support card purchases in CRC and USD.

**Gmail only, for now.** The server connects to Gmail's IMAP server with your address and a Google *app password* (an application-specific password; the wizard links to Google's instructions). There is no field for another host, so Fastmail, iCloud, Outlook or your own IMAP server cannot be used today. Before the wizard: Google only offers app passwords when **2-Step Verification** is on for the account, and accounts run by an organization (Workspace) or enrolled in Advanced Protection may not offer them at all; IMAP access must also be allowed in Gmail. CoinCraft opens the folder by its English name, `[Gmail]/All Mail`, which Gmail localizes for other display languages: if the connection test succeeds but nothing is ever found, set Gmail's display language to English (a known limitation). It reads that folder, so **the Gmail account must be the one that receives the bank alerts**: if your bank writes to another address, set up automatic forwarding from it to the Gmail account first. CoinCraft only opens the folder read-only and fetches with `BODY.PEEK`, so it does not set the read flag or change or move mail. The app password itself, however, is **not** limited to reading: it gives IMAP access to the whole Google mailbox. The safer setup is a dedicated Gmail account that only receives forwarded bank alerts.

Onboarding (Settings, Bank import) is a six-step wizard:
1. **Permission**: tick the box confirming that you understand what is read and that you can disconnect at any time.
2. **Mailbox**: enter the Gmail address and the app password and press *Test connection*. The password is stored encrypted and never shown again.

![The Mailbox step after a successful connection test](../images/bank-import-wizard.png)

3. **Banks**: the banks found among the senders. Unsupported ones are listed with an *Add support for this bank* button (see the [AI assistant](assistant.md)); their mails are not read beyond the sender.
4. **Accounts**: map each bank card or account found to a CoinCraft account (CRC, USD or EUR), or let the wizard create one. A card charged in a currency its account does not use is allowed: its purchases are confirmed in Review, see [Foreign currencies](foreign-currency.md). A card without an account is not lost: its movements wait in Review, *Unassigned account*.
5. **Preview**: a dry run over the last 4 weeks that shows what would be booked. It writes nothing.
6. **Activate**. The server then checks the mailbox every 5 minutes; you can pause and resume at any time. Items it cannot book unambiguously appear in [Review](review.md). Rules can send recurring merchants to a category automatically.

An account can also carry its own **last 4 digits** (card or IBAN) and a **bank** in its edit page or through MCP. Saving both writes the same mapping as step 4, and the save is refused (`last4_in_use`) when that card is already mapped to another account or carried by another of your accounts. The reverse also holds: a manual mapping (step 4 or *Assign account* in Review) is refused while another account carries that bank and digits; clear them on that account first. Digits without a bank match any bank, but only when a single account of that type and currency has them; otherwise the mail waits in Review.

SINPE, transfer, account-movement and card-payment emails are no longer read automatically. They appear in Review under **Not understood** (*Sin entender* in Spanish), where you can create the movement by hand.

To read another kind of email automatically, build your own pattern from the bank's domain. For example, choose two or three salary-deposit emails from that domain, start **Add support for this bank** in the AI assistant, and review the proposed pattern. A salary email can identify **Empresa Ficticia S.A.** as the employer and **JOHN DOE** as the account holder. Save the pattern after checking its fields. An own pattern on a bank domain is **PRIVATE**: never shared, whether you are an administrator or not. It reads **ONLY** mails that no built-in template reads.

## Ignore recurring notices

In **Review → Not understood**, choose **Always ignore emails like this** on a recurring notice. Review the sender domain, exact subject and matching emails in your queue. To move those emails to **Ignored** as well, select **Move these emails to Ignored too** before saving. Built-in parsers still handle recognized emails first. A bank can send purchases and notices with the same sender and subject, and can change a purchase's layout without notice, so an email whose sender and subject match a built-in bank format is never ignored by a rule: if the app cannot read it, it stays in **Not understood**. The dialog says so when that applies, and it does not offer to move those emails. Rules for other subjects work as described, and existing rules follow the same behavior with no change needed. Mail already ignored by a rule before this version stays ignored; only new mail is protected, so look through **Ignored** for purchases you expected.

Turn off the rule under **Settings → Bank import → Private ignore rules** to stop applying it to future emails.

## Pattern rules

One rule can cover several similar merchants. In the merchant rule dialog, *Pattern (advanced)* replaces the exact merchant text with a regular expression, for example `seguro vida plan [ab]` or `mercado ejemplo (norte|sur)`.

- **Full match, ignoring case.** The pattern is compared against the whole merchant, not a part of it, without telling upper and lower case apart; repeated spaces in the merchant count as one. `mercado ejemplo (norte|sur)` matches "MERCADO  EJEMPLO NORTE" but not "mercado ejemplo norte 2".
- **Priority.** An exact rule always wins over a pattern. When exactly one pattern matches, its category and its linked planned charges apply. When two or more patterns match the same merchant, none applies: the movement gets no category, stays unreviewed, and a planned charge it could fulfil goes to [Review](review.md) instead. For planned charges only the rules linked to that charge count.
- **Limits.** At most 200 characters and 100 patterns per user. A pattern that also matches empty text (such as `.*`) is refused as too broad, and one that would take too long to evaluate is refused as too complex; an invalid expression is refused with a hint to check parentheses and brackets.
- **Test before saving.** *Test* (*Probar*) lists the merchants in your emails that the pattern would catch, with how many emails and the last date for each. It flags a merchant that already has an exact rule (*Exact rule wins*) and one that another pattern also covers (*Clashes with another pattern*). Test every pattern before saving it.

## Linking planned charges

A merchant rule (Settings, Bank import, *My rules*; *New rule* creates one from the merchant text exactly as the
bank writes it) can also name the planned recurring charges it pays, from [Planning](planning.md): *Link planned
charge* opens a list of your recurring expenses and incomes. Each linked charge has its own **amount margin** (empty
= any amount) and **days of margin** (0 to 15). A bank movement of that merchant then fulfils the linked charge of
the same account and kind (expense or income) whose date and amount fall within the margins, instead of being
booked a second time. The closest amount wins; a tie, or a movement outside every margin, goes to Review. A charge
belongs to one merchant rule at most, and only charges on accounts you own can be linked (your imports only book
into your own accounts); the rule, its category and its links are saved together or not at all. Without a link nothing is
matched: the movement is booked as a plain entry, even if its text equals the charge's description. *Unlink* only
removes the link.

A connected agent can link a charge without the web page: the MCP `update_recurring` tool takes `bank_merchant`, the merchant as the bank writes it (`null` unlinks), and `recurring_rules` shows which charges are still unlinked. It creates the merchant rule when missing, and that rule also categorises the merchant's future mails.

![My rules with a merchant rule that pays two planned charges](../images/bank-rules-list.png)

![A merchant rule with two linked charges and their margins](../images/bank-rule-links.png)

A movement that went to Review that way (*To decide*, flagged *Possible duplicate*) says why: "Matches 2
planned charges" or "Outside the margin of Internet (₡25,415–₡29,415)". *Link to planned charge* lists the planned
charges of the same account and kind up to 15 days before or after it, the ones of this merchant's rule first, each
with its date, whether it is still pending or already created, and the difference (bank amount minus planned). The
one you pick takes the bank amount and date and counts as reviewed; no second entry is made. *Always link this
merchant to this charge* (on by default for a charge no rule has yet) adds it to the merchant's rule, creating the
rule if needed; its margins are edited later in *My rules*. A charge already linked to another merchant's rule can
be picked, but not remembered. *Undo* in the confirmation puts everything back: the planned entry as it was (or
pending again), the email back in Review, and the link only if that action made it.

![Link to planned charge: the charges of this merchant's rule first, then the account's other charges](../images/review-link.png)

Your bank is not listed? Use the [AI assistant](assistant.md) to generate a parser from sample emails.
