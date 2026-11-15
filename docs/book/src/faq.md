# FAQ

**Is there a hosted version?** No. CoinCraft is self-hosted only.

**Which languages?** Spanish and English, per user.

**Which currencies?** CRC, USD and EUR. Exchange rates come from the Costa Rica central bank (BCCR) once an admin saves its access token; without one (or outside Costa Rica) admins enter each day's rate by hand. See [Administration](user-guide/admin.md).

**Do I need the hosted-service import or the AI assistant?** No, both are optional.

**Can I run without HTTPS?** Only on localhost. Cookies are Secure and PWA/Web Push need https.

**I forgot my password.** See [Operations](operations.md#password-reset-and-lockouts).

**Can I add currencies or banks?** Currencies: no. Banks: via the AI assistant or a parser contribution ([how](contributing-banks.md)).

**Why is a SINPE, transfer, account-movement or card-payment email in Review?** Those emails are no longer read automatically. They appear in **Not understood**; create the movement by hand or build a private pattern for the bank's domain.

**Is there a mobile app?** It is an installable PWA (browser menu, Add to Home Screen; needs https). iOS push works only for an installed PWA.

**Can I export my data?** Yes: CSV and XLSX, and everything lives in a standard PostgreSQL database you control.

**What if I lose the KEK?** Stored third-party credentials and two-factor seeds are unrecoverable, and users with two-factor on cannot sign in until the operator runs `coincraft-cli disable-totp` for them (or clears the seeds). Entries and passwords are not affected. See [Operations](operations.md#key-rotation).

**How many users?** No built-in limit; invite as many as you need.

**Where are my receipts?** In the `attachments` Docker volume; back it up with the database.

**Does it send email for password resets or invitations?** No. Admins copy invite and password reset links by hand.
