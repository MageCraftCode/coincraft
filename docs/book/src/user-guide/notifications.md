# Notifications

Settings, Notifications. Each user enables the channels they want and can send a test message:
- **In-app**: a list inside the app.
- **Web Push**: needs https and the browser's permission. On iOS the app must be installed to the home screen. The server generates its own push key on first start.
- **Email**: your own SMTP server (host, port, username, password, from and to address; Gmail works with an app password). Port 465 uses implicit TLS, other ports require STARTTLS, and the relay's certificate is verified: a relay without login or with a self-signed certificate does not work. SMTP is set per user, so each of you enters it (there is no instance default). The server refuses loopback and link-local addresses; a LAN relay is fine (the dev-only switch in [Configuration](../configuration.md) is about exchange-rate and import hosts, not SMTP).
- **Telegram**: create a bot with [BotFather](https://t.me/BotFather) (the server needs outbound internet access to Telegram; each user saves their own Telegram settings. Prefer **one bot per user**: *Detect chat id* reads the most recent chat that wrote to the bot, so two people pressing it at once can bind an alert to the wrong chat. If you do share a bot, do the detection one person at a time), paste its token, send the bot a message and use "detect chat id".

Notices: entry reminders, an account falling below its limit, budgets reaching 80 % and 100 %, a recurring entry created, the monthly report, a paused import or exchange-rate job, and the optional per-transaction alert. Items waiting in Review do **not** send a notice; they show as a count on the Review menu entry. Credentials are stored encrypted. A channel that keeps failing is paused and can be reactivated.

## Alert on every transaction
Off by default. Switch it on at the bottom of the Notifications tab and each transaction in the accounts you can see (yours, shared ones, and what the bank import or an agent books) sends one notice to your active channels with the **amount, description and account**. This is the one case where a notice carries amounts; all other notices name only the type and the category or account.

![The Alert on every transaction switch turned on](../images/notifications.png)

- Everyone who can see the account and has the switch on is alerted, **including the person who created the entry**: a couple sharing an account both hear about each other's purchases and their own. The switch is per person.
- A foreign-currency card purchase is announced only when you confirm it in Review (before that no entry exists), see [Foreign currencies](foreign-currency.md).
- A new [installment plan](installments.md) sends one message for the whole plan; a bulk bank import sends one summary ("12 movements imported") instead of one per entry.
- A recurring entry gives a single notice when it is created, not an extra one on top of the alert.

## What the messages look like
Email notices are sent as a short message with a plain-text version and a branded HTML version with the CoinCraft logo (the subject line is the notice text, in your language; HTML is escaped, so a merchant name cannot inject markup). Push and Telegram carry the same text. The text is cleaned of control characters, so a merchant name cannot inject headers or formatting. The monthly report email says only that your report is ready.
