# Notifications

Settings, Notifications. Each user enables the channels they want and can send a test message:
- **In-app**: a list inside the app.
- **Web Push**: needs HTTPS and the browser's permission. On iOS 16.4 or newer, open CoinCraft in Safari, choose **Share → Add to Home Screen**, and turn on **Open as Web App** if shown. Launch CoinCraft from its Home Screen icon, then choose **Enable on this device** in the Push notifications card. Use **Test** on the same card to verify delivery. The server generates its own push key on first start.
- **Email**: through your own SMTP account (Gmail, iCloud, Fastmail, your domain's mail host, a LAN relay). Step by step in [Set up email (SMTP)](#set-up-email-smtp).
- **Telegram**: create a bot with [BotFather](https://t.me/BotFather) (the server needs outbound internet access to Telegram; each user saves their own Telegram settings. Prefer **one bot per user**: *Detect chat id* reads the most recent chat that wrote to the bot, so two people pressing it at once can bind an alert to the wrong chat. If you do share a bot, do the detection one person at a time), paste its token, send the bot a message and use "detect chat id".

Notices: entry reminders, an account falling below its limit, budgets reaching 80 % and 100 %, a recurring entry created, the monthly report, a paused import or exchange-rate job, and the optional per-transaction alert. Items waiting in Review do **not** send a notice; they show as a count on the Review menu entry. Credentials are stored encrypted. A channel that keeps failing is paused and can be reactivated.

## Alert on every transaction
Off by default. Switch it on at the bottom of the Notifications tab and each transaction in the accounts you can see (yours, shared ones, and what the bank import or an agent books) sends one notice to your active channels with the **amount, description and account**. This is the one case where a notice carries amounts; all other notices name only the type and the category or account.

![The Alert on every transaction switch turned on](../images/notifications.png)

- Everyone who can see the account and has the switch on is alerted, **including the person who created the entry**: a couple sharing an account both hear about each other's purchases and their own. The switch is per person.
- A foreign-currency card purchase is announced only when you confirm it in Review (before that no entry exists), see [Foreign currencies](foreign-currency.md).
- A new [installment plan](installments.md) sends one message for the whole plan; a bulk bank import sends one summary ("12 movements imported") instead of one per entry.
- A recurring entry gives a single notice when it is created, not an extra one on top of the alert.

## Set up email (SMTP)
CoinCraft does not send mail itself: it logs in to an SMTP server you already have, the same way a mail app does. SMTP is **per user** (there is no instance default and no `.env` setting), so each person fills in their own card. The *Monthly report by email* switch stays greyed out until this card is saved.

1. Open **Settings → Notifications → Email (SMTP)**.
2. Fill in the fields:

   | Field | What to enter |
   |---|---|
   | **Server** | The SMTP host name of your provider, for example `smtp.gmail.com`. An IP address also works. |
   | **Port** | `587` (STARTTLS) or `465` (TLS from the first byte). See [TLS](#tls-and-what-does-not-work). |
   | **Username** | The login for that SMTP server; with most providers it is the full email address. |
   | **Password** | An **app password** where the provider offers one (Gmail, iCloud, Fastmail, Yahoo), not your normal password. Stored encrypted and never shown again: the card then reads *Set · updated <date>*; use **Replace** to change it. |
   | **Sender** | The *From* address, as `me@example.com` or `Name <me@example.com>`. Use the account's own address (or an alias the provider lets it send as); many providers reject or rewrite any other one. Mail always shows the sender name *CoinCraft*, whatever name you type here. |
   | **Recipient** | Where the notices arrive, as `me@example.com` or `Name <me@example.com>`. Can be the same address as the sender. |

3. Press **Save changes**, then **Test**. A working setup shows *Test sent · <time>* and a test email arrives (check spam the first time). If it fails, the card shows the reason; see [Errors](#errors).
4. Turn on the switch on the card if it is off, and optionally *Monthly report by email* below.

### Common providers

| Provider | Server | Port | Username | Password |
|---|---|---|---|---|
| Gmail / Google Workspace | `smtp.gmail.com` | 587 or 465 | full address | [app password](https://myaccount.google.com/apppasswords) (needs 2-Step Verification on) |
| iCloud Mail | `smtp.mail.me.com` | 587 | full iCloud address | app-specific password from account.apple.com |
| Fastmail | `smtp.fastmail.com` | 465 | full address | app password (Settings → Privacy & Security) |
| Yahoo Mail | `smtp.mail.yahoo.com` | 465 or 587 | full address | app password |
| Own domain / hosting | as given by your host | 587 or 465 | as given by your host | the mailbox password or an app password |

Providers that only accept OAuth sign-in for SMTP (for example Microsoft accounts where basic authentication is turned off) cannot be used: CoinCraft logs in with username and password only (`PLAIN`/`LOGIN`). Use another account, or a relay that accepts a password.

### TLS and what does not work
- Port **465** uses implicit TLS; **every other port must offer STARTTLS**, or the connection is refused. There is no plain-text mode, so port 25 without STARTTLS does not work.
- The server's certificate is verified against the **Server** name. A self-signed certificate, or entering an IP while the certificate names a host, fails with *Could not establish a secure connection*.
- A login is required: a relay that accepts mail without username and password does not work.
- The server must resolve to a reachable address. Loopback (`localhost`, `127.0.0.1`) and link-local addresses are refused because the app runs in a container where they mean the container itself; a relay on your LAN (`192.168.x.x`) is fine. The dev-only switch in [Configuration](../configuration.md) is about exchange-rate and import hosts, not SMTP.
- The app container needs outbound access to the SMTP port; some home ISPs and cloud hosts block 25 and sometimes 465/587.

### Errors
| Message on the card | Meaning | What to do |
|---|---|---|
| The server rejected the username or password. | The server answered 530/534/535. | Check the username (usually the full address) and use an app password; with Gmail, 2-Step Verification must be on to create one. |
| Could not establish a secure connection with the mail server. | TLS handshake failed. | Use 465 or 587 as the provider documents, check the host name matches the certificate, no self-signed certificates. |
| The mail server is not reachable. | DNS lookup, connection or a 45-second send timed out. | Check the host name and port, and that the server can reach the internet on that port (`docker compose exec app getent hosts smtp.gmail.com`). |
| That mail server address is not allowed. | The host resolves to loopback or link-local. | Use the relay's LAN or public address. |
| The server rejected the message. | Permanent refusal after login, often the *Sender* address. | Use the account's own address as Sender. |

Unreachable and TLS errors are retried; after the retries run out, and at once for a wrong password or a rejected message, the channel is marked failing and paused, and a notice tells you on your other channels. Fix the settings, press **Test**, then **Reactivate**.

## What the messages look like
Email notices are sent as a short message with a plain-text version and a branded HTML version with the CoinCraft logo (the subject line is the notice text, in your language; HTML is escaped, so a merchant name cannot inject markup). Push carries the same text. The text is cleaned of control characters, so a merchant name cannot inject headers or formatting. The monthly report email says only that your report is ready.

### Telegram format
Telegram messages are sent with `parse_mode=HTML` and `disable_web_page_preview` on. Every message has the same shape: one round icon, a bold title that starts with "CoinCraft", a detail line, and, when `PUBLIC_URL` is set, a text link. The URL is never printed; the link text is "Abrir movimiento" / "Open entry" (or "Revisar importación", "Abrir presupuesto", and so on) and the target is the same page the in-app notice opens. Without `PUBLIC_URL` the message has no link line.

| Notice | Icon |
|---|---|
| Expense | 🔴 |
| Income | 🟢 |
| Transfer | 🔵 |
| Installment purchase | 🔴 |
| Bulk import summary, recurring entry created | ⚪ |
| Budget at 80 % | ⚠️ |
| Budget at 100 % | ‼️ |
| Reminder | 🔔 |
| Account below its limit | ⚠️ |
| Monthly report | 📊 |
| Paused import, mail or channel job | ⏸️ |
| Exchange rate failing | 🟡 |
| Security notices (password reset, email changed, two-step off) | 🟣 |
| Accounts moved or received | 👥 |
| Test | ✅ |

Technical notes:
- **Entry alerts** are built from the stored notice text (`<amount> · <description> · <account>`) and the entry page it links to (`expenses`, `incomes`, `review`). A transfer is only recognised when the text has no sign and the accounts read `A → B`; a sign that contradicts the page, a text with more or fewer parts than the format allows (for example an account name that contains " · "), or an unparsable text falls back to the title plus the raw text. A notice is never dropped and no name is cut; the link is kept.
- **Escaping**: every user-derived value (names, descriptions, accounts) and the link target are HTML-escaped exactly once, so a name like `<b>x</b>` or `</a><a href=…>` is shown as text.
- **Length**: the whole body, after escaping, is capped at Telegram's 4096 characters. If the title and the link do not fit (a very long `PUBLIC_URL`) the link is dropped; otherwise the detail is trimmed on an entity boundary. The alert itself is never lost.
- **Privacy** is unchanged: only the per-transaction alert carries an amount. Email, push and in-app text are byte-for-byte what they were before; only the Telegram transport changed.
- A message the Telegram API rejects as malformed (HTTP 400) is a permanent failure of that delivery, as before.
