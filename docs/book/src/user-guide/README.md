# User guide

Sign in with your email and password, an invitation link, or an [identity provider](#sign-in-with-an-identity-provider) if your administrator has enabled one. The UI language
(Spanish or English), timezone and main currency are per user, in Settings. Dates are shown as
`dd/MM/yy HH:mm` in your timezone, and reports group by your local day.

Layout: a sidebar on desktop; on phones a menu button (top left) opens the same list as a slide-out drawer, with search, the period picker and the bell at the top and a round **+** button for a new entry. You can install CoinCraft as an app from your browser's menu (needs HTTPS). Optional, read-only offline access is described in [English](offline.md) and [Spanish](offline.es.md); signing in, downloading and refreshing data still need the server.

![The Overview page: this month's balance, a daily chart of expenses and incomes and the latest entries](../images/overview.png)

Pages: Overview, Expenses, Incomes, graphs for both, Budgets, Planning, Locations, Review, Export,
Import data, Settings. On a phone they are in the menu drawer:

![The Overview on a phone](../images/mobile-overview.png)

The **Overview** shows the money left in the period (incomes minus expenses; this is different from the end-of-month *balance* of your accounts shown in Planning), a **daily chart** (red bars are expenses, green bars incomes; hover or tap a day for its expenses, income and net; an arrow marks a bar that goes off the scale; the line marks today) and the latest entries by date or by category. The period is your [financial month](financial-month.md) unless you pick another.

The **Show planned** toggle starts on and remembers your choice in the browser. It uses the selected period's dates to include planned incomes and expenses in movement lists and their totals. On a phone it is in the **Period and accounts** panel (the calendar button), as the first row above the accounts; on Export it stays in the top bar. On a wider screen it is in the top bar. Open **All movements** to see both kinds together.

## Sign in with an identity provider

When your administrator enables [OpenID Connect](../install.md#optional-openid-connect-sign-in),
**Sign in with your identity provider** appears on the login page.

- **Joining CoinCraft.** Choose **Sign in with your identity provider** and sign in with
  an assigned provider account. When your administrator allows first-sign-in account
  creation, CoinCraft creates your account on the first successful sign-in. Otherwise,
  ask for an invitation to create a local account and then link your provider as
  described below. If CoinCraft reports that your email needs verification, confirm
  the address with your provider or contact your administrator. Start again from CoinCraft's
  login page after verification so the provider sends the updated status.
- **Linking an existing account.** Sign in with your CoinCraft password, open
  **Settings → Security → Identity provider**, and choose **Link identity provider**.
  Confirm your local password and enter a two-factor or recovery code if applicable,
  then sign in at the provider with a verified email. You can use either method on
  your next sign-in.
  If provider sign-in reports that your email already belongs to a CoinCraft account,
  use this linking flow.
- **Adding a local password.** In **Settings → Security → Identity provider**, choose
  **Create local password**. In **Profile**, choose **Confirm with your identity provider**.
  After you return, enter a new password within five minutes and supply a CoinCraft
  two-factor or recovery code if enabled. You can then sign in with your email and
  password on the same account.
- **Unlinking.** With a local password set, choose **Unlink identity provider** under
  **Settings → Security → Identity provider**. Confirm your local password and enter
  a two-factor or recovery code if applicable. Changing or resetting an existing
  CoinCraft password also removes the provider link. You can link it again from Security.

## Settings, Profile

The first Settings tab holds your account basics.
- **Name**: shown to people you share accounts with (up to 60 characters). Empty means the part of your email before `@`.
- **Email**: your sign-in name. Changing it needs your current password and, when two-factor is on, a code or recovery code. It signs out your other sessions and revokes your API tokens; this session stays. There is no verification mail: a typo is fixed by an admin password reset or a new change here. Your authenticator entry keeps the old email as its label, which is harmless.
- **Password**: change it here (12+ characters). It signs out your other sessions and revokes your API tokens.
- **Danger zone**: delete your movements or your whole user, see [Delete your data](danger-zone.md).

![The Profile tab with name, email and password cards](../images/settings-profile.png)

The other Settings tabs: General (language, theme, time zone, default currency and the [financial month start](financial-month.md)), Security, Notifications, Categories and tags, Accounts and sharing, Bank import, AI assistant, Import services, API tokens and, for admins, Administration.
