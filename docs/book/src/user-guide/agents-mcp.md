# Agents (MCP)

CoinCraft has a built-in [MCP](https://modelcontextprotocol.io) server, so an AI agent (Claude Code, Claude Desktop, a home-automation agent, any MCP client) can read your finances and, if you allow it, record entries and manage budgets. It runs inside the app, at `/mcp` (an admin can switch it off in Settings → Administration → MCP server: `/mcp` then answers `404` to everyone and tokens keep working for the REST API; it is on by default), and every call acts as the token's owner: same accounts, sharing rules and data checks as the web UI.

It is meant for the local network only, but it is **open by default**: there is no switch to turn it off, and the app enforces local-only in one narrow way: `/mcp` answers `404` to a peer inside `COINCRAFT_TUNNEL_CIDR`, the address your public tunnel *container* connects from (see [Install](../install.md#client-ip-and-rate-limiting)), decided by the TCP peer address (headers and `Host` are ignored; the one exception is an OAuth-issued token with `PUBLIC_URL` set, see [Connect the Claude app](#connect-the-claude-app-oauth)). Every other peer gets through. If `COINCRAFT_TUNNEL_CIDR` is unset nothing is refused. So **any other way of exposing the app publicly must block `/mcp` itself**: a tunnel run as a host service, Tailscale Funnel, or a public reverse proxy all look like a normal host proxy to the app (see "Block `/mcp` on anything public"). A browser `Origin` header, if sent, must match `Host` (else `403`); MCP clients send none.

## Reaching it from another machine

By default the app is published on `127.0.0.1:8095`, so only the server itself can call `/mcp`. To let a laptop on your LAN or tailnet reach it, serve it over https from the host proxy, which keeps the loopback publish that [Install](../install.md#6-reverse-proxy-with-https) relies on. Pick the one that matches your setup:

- **LAN name with a private CA** (a Caddy site on the host, see [Install](../install.md#home-or-lan-only-setups-no-public-domain)): the agent URL is `https://coincraft.example.lan/mcp`. The laptop must trust the CA that signed it. Without that, Node-based clients fail with a certificate error such as `unable to verify the first certificate` or `self-signed certificate in certificate chain`. For Claude Code, start it with the root certificate in the environment: `NODE_EXTRA_CA_CERTS=/path/to/root.crt claude`. Other clients: see their documentation for trusting a CA.
- **Tailnet** (Tailscale): if the app is served on your tailnet name as described in [Install](../install.md#home-or-lan-only-setups-no-public-domain), the URL is `https://host.tailnet.ts.net/mcp` and the certificate is publicly trusted, so no CA setup is needed. Only devices on your tailnet can reach it. This holds only while you do not use Funnel for the same service (below).
- **Plain http on a trusted LAN, at your own risk.** Set `COINCRAFT_PUBLISH` to the host's one LAN address (never `0.0.0.0`) and `docker compose up -d app`; the URL is `http://192.0.2.10:8095/mcp`. The bearer token then crosses the network in clear text. Loopback is no longer bound, so repoint your host proxy's upstream to the same address. Docker-published ports bypass `ufw`; restrict the port to your LAN yourself, for instance with a `DOCKER-USER` rule (syntax depends on whether your Docker uses iptables or nftables; the Docker documentation on packet filtering has the current form), and confirm from a machine that must not have access that a request to the port times out. Never forward the port from your router.

### Block `/mcp` on anything public
The built-in guard refuses only the configured tunnel peer. If any path to the app is reachable from the internet (a public reverse proxy, a tunnel run as a host service, Tailscale Funnel), deny `/mcp` at that layer, for example:

```caddyfile
# Caddy, in the public site block
@mcp path /mcp*
respond @mcp 404
```
```nginx
# nginx, in the public server block
location /mcp { return 404; }
```
Do not use Tailscale Funnel for this service: it has no per-path deny rule that this documentation can verify, so it would publish `/mcp` too. For a host-run tunnel, use one that lets you reject the path, or put the Caddy/nginx block above in front of it, and run the same outside check as in [Install](../install.md#mandatory-check-after-the-proxy-is-live). A token is still required, but there is no reason to leave the endpoint reachable.

## Connect the Claude app (OAuth)

The Claude app (web and mobile) connects from Anthropic's servers and cannot send a static `Authorization` header, so CoinCraft also speaks OAuth 2.1 for `/mcp`. It is on only when `PUBLIC_URL` is set (see [Configuration](../configuration.md)); without it the OAuth endpoints answer `404` and `/mcp` takes API tokens only. Over the public tunnel (a peer inside `COINCRAFT_TUNNEL_CIDR`), `/mcp` accepts **only OAuth-issued tokens**, and only when `PUBLIC_URL` is set: a plain API token, or any other request, still gets `404`; a missing or invalid token gets `401` with the discovery header the Claude app needs. The local network is unchanged and accepts both kinds. The Administration MCP switch applies everywhere. Keep the `/mcp` block above for any *other* public path (a host proxy, Funnel): it exists to stop plain API tokens, and OAuth tokens only need the tunnel.

1. In the Claude app: Settings, Connectors, **Add custom connector**, and enter `<PUBLIC_URL>/mcp` (for example `https://coincraft.example.com/mcp`).
2. Claude registers itself and opens CoinCraft's consent page. Sign in as usual (password and, if you use it, the two-factor code).
3. **Choose the permissions** the app gets. `Read` is always granted; nothing else is ticked for you. Press **Allow**, or **Cancel** to refuse.

The app then holds a short-lived access token (1 hour) and a refresh token (30 days, rotated on every use). The consent page names the app as it registered itself plus the host it will return to, so check that it says `claude.ai`.

Revoke any time in Settings, API tokens, **Connected apps**. Revoking stops the app at once. The same happens to every connected app when you change your password or email, turn two-factor off, use a recovery code, or an admin disables or resets your account. These tokens are not listed under your API tokens. Connecting and revoking appear in the admin audit log.

## Create a token

1. Settings, API tokens, create a token. Use **one token per agent**, so each can be revoked alone.
2. Pick the least scopes the agent needs (below) and a lifetime of 1 to 365 days (an expiry is required; shorter is safer).
3. Copy the token (`cc_...`) now; it is shown once. Delete the token to revoke it.

In the token form `entries:write` is called **Entries**, `budgets:write` is called **Planning**, `accounts:write` is called **Accounts** and `categories:write` is called **Categories**. For an always-on agent, pick a lifetime and set a calendar reminder to create a replacement token and revoke the old one before it expires.

| Scope | Allows |
|---|---|
| `read` | All read tools (`whoami`, lookups of ids). Without it the agent cannot look up the account, category and tag ids that writes need. |
| `entries:write` | Create and edit entries (dated now or in the past), transfers, and the Review actions. |
| `budgets:write` | Budgets, recurring rules, and anything planned: future-dated entries, planned transfers and repeating entries need this scope even through `create_entry` / `create_transfer` (otherwise `budgets_scope_required`). |
| `accounts:write` | Creating and editing accounts (`create_account`, `update_account`, including archiving). Never deleting or sharing; only accounts you own (an account shared with you is refused). Tokens made before this scope existed do not have it. |
| `categories:write` | Creating categories and tags (`create_category`, `create_tag`). Create only: no editing, archiving or deleting. Tokens made before this scope existed do not have it. |
| `delete` | Deleting. Off by default; a delete needs `delete` **and** the domain scope (`entries:write` for `delete_entry`, `budgets:write` for budgets and recurring rules). |

Scopes apply to bearer tokens on the whole HTTP API, not only `/mcp`. A tool the token cannot use is not listed to the agent. **Limitation: tokens are per user, not per account.** A token with `read` sees everything you can see, and one with `entries:write` can edit every entry you can write to, including accounts shared with you, not only the ones it created. To confine an agent to one account:
1. An admin creates an invite for a new user for the agent (it needs its own email address and a password you keep; nobody has to read mail there).
2. You (the account owner) share **only that account** with it: **write** if the agent records entries, **read** if it only reports (Settings, Accounts and sharing).
3. Sign in as that user and create the token with the least scopes. The agent then sees only what that user sees: the shared account, and categories and tags of its own user (so create the ones it needs there, or give it ids and names from that user).
That user's own settings apply to it: its bank import is off unless someone sets it up, and *Alert on every transaction* alerts that user's channels, not yours. As the owner you are still alerted of entries the agent adds if you have the switch on.

## Connect a client

Claude Code (scope `local`, the default, keeps the entry private to you in `~/.claude.json`; do not use `-s project`, which writes the token into a `.mcp.json` you may commit):

```sh
NODE_EXTRA_CA_CERTS=/path/to/root.crt claude mcp add --transport http coincraft \
  https://coincraft.example.lan/mcp --header "Authorization: Bearer cc_..."
```
(Leave out `NODE_EXTRA_CA_CERTS` for a tailnet or other publicly trusted name.) Confirm with `claude mcp list`. To keep the token out of the command line and shell history, see Claude Code's documentation on environment-variable expansion in MCP configuration. Clients that only speak stdio, such as Claude Desktop, need a remote-MCP bridge; see that bridge's and the client's own documentation for the config file, certificate trust and options for plain http.

Generic client (JSON, field names vary by client):

```json
{
  "mcpServers": {
    "coincraft": {
      "type": "http",
      "url": "https://coincraft.example.lan/mcp",
      "headers": { "Authorization": "Bearer cc_..." }
    }
  }
}
```

The transport is Streamable HTTP with JSON-RPC (`initialize`, `tools/list`, `tools/call`). Only `Authorization: Bearer` tokens work; cookies do not. MCP clients send no browser `Origin`, which is fine.

Test a token first. `whoami` returns the user and the scopes the token carries, so call it before anything else (`initialize` is not required first):

```sh
curl -sS https://coincraft.example.lan/mcp -H "Authorization: Bearer cc_..." \
  -H 'Content-Type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"whoami","arguments":{}}}'
```
Success is a JSON-RPC result whose `content[0].text` holds the data and `"isError": false`. A tool that fails still answers HTTP 200 with `"isError": true` and text `{"code": "..."}`. Other answers are plain HTTP errors (below). Only `POST` is accepted (`405` otherwise). Each token is limited to 120 calls per minute (`429`).

Least-privilege check: with a token that lacks `delete`, a delete is refused and nothing changes. `tools/list` does not show `delete_entry` to that token, and calling it anyway answers HTTP 200 with:

```json
{"jsonrpc":"2.0","id":2,"result":{"content":[{"type":"text","text":"{\"code\":\"forbidden\"}"}],"isError":true}}
```
(A tool name that does not exist at all gets a JSON-RPC error `-32602 unknown tool` instead.) Confirm with `entry` that the row is still there.

Suggested scope sets: an expense logger is `read` + `entries:write`; a reporter is `read`; add `budgets:write` only for an agent that plans, `accounts:write` only for one that manages your accounts and `categories:write` only for one that creates categories or tags. A token stops working when it expires (1 to 365 days) and then gets `401`; create a new one before that date.

## Tools

- **`read`** (list calls return ids; use them below): `whoami` (user, timezone, currency, scopes), `accounts` (balances, in the order the user set; `sort_order` is only the tiebreak for accounts the user has not placed), `categories`, `tags`, `entries` (period, filters, paged), `entry`, `summary` (period totals, by category and day), `graphs`, `budgets`, `planning`, `review` (bank-import queue, no raw mail text), `recurring_rules` (the recurring rules you can see, with `bank_merchant`: null means imported movements will not fulfil it, and `bank_merchant_pattern`: true when that merchant is a regex), `bank_rule_preview` (`pattern`: the bank-mail merchants a regex would match, as `{matches:[{merchant, mails, last_at, exact_wins, overlaps}], more}`; use it before linking a pattern), `fx_rate`.
- **`entries:write`**: `create_entry`, `update_entry`, `create_transfer`, `adjust_balance` (sets an account to a target balance with one `adjustment` entry; `entries` lists it with kind `adjustment`), `review_accept`, `review_set_category` (`apply_always` also creates a rule for the merchant).
- **`budgets:write`**: `create_planned_entry`, `create_budget`, `update_budget`, `create_recurring` (`kind` may be `transfer` with a `to_account_id` of the same owner: the fixed `amount` leaves `account_id`, and across currencies the received amount is converted on each occurrence's day), `update_recurring` (`bank_merchant` links the rule to the merchant as it appears in the bank mail so imports fulfil its occurrences: the merchant rule is made if missing, with `bank_merchant_pattern: true` the value is a regex over the whole merchant (see [Pattern rules](bank-mail.md#pattern-rules)), `null` unlinks and keeps it; account owner only, not for transfers; the merchant rule also categorises that merchant's future mails).
- **`accounts:write`**: `create_account` (`name`, `currency` CRC, USD or EUR, optional `type` cash, bank, card, savings or other, `initial_balance`, `balance_limit`; `idempotency_key` is required, a retry returns the same account) and `update_account` (an account id; `name`, `type`, `initial_balance`, `balance_limit`, `archived`, `sort_order` (a tiebreak only: the order the user sees is their own, set in the app); the currency cannot change).
- **`categories:write`**: `create_category` (`name`, `kind` expense or income, optional `icon` and `color` as lowercase #rrggbb) and `create_tag` (`name`). A name already in use returns `name_taken`; list categories and tags first.
- **Installments** (0 % monthly plans, see [Installments](installments.md)): `convert_to_installments` (an expense id, 2 to 60 payments, optional `first_date`, `idempotency_key`; needs `entries:write` and `budgets:write` because the later payments are planned entries) and, with `delete` as well, `pay_off_installments` (a **plan id**, shown as `installment.plan_id` on the entries, and a date) and `delete_installment_plan`.
- **`delete`** (plus the domain scope): `delete_entry`, `delete_budget`, `delete_recurring`.

Rules the agent must follow:
- Accounts are given **by id** (`account_id`; `from_account`/`to_account` for transfers): call `accounts` first. Categories and tags (`category_id`, `category`, `tag_ids`, `tag`) take an **id or a name**: a name is matched exactly, ignoring case and surrounding spaces, among your own active categories/tags. An unknown or foreign id or name answers `not_found`, a name that matches several rows answers `ambiguous_name` with the kinds it found, unless the kind settles it: a write's own `kind`, or for `update_entry` and `review_set_category` the entry's kind. The `entries` filters `category` and `tag` match every category/tag of that name, whatever its kind (an income and an expense category both called Food are both included); tags are never created from a name.
- Every create needs an `idempotency_key` (1 to 100 characters, yours to choose; it is scoped to you and the account). A retry returns the same record instead of a duplicate. Use a fresh key for each new entry: a reused key returns the earlier record and does **not** record the new data, and using one key for an entry and a transfer answers `idempotency_key_reused`.
- Amounts are positive decimal strings; the sign comes from `kind` (`expense` or `income`).
- Dates are local (`YYYY-MM-DDTHH:MM`, in your timezone) or RFC 3339.
- Entries and transfers made this way show "Created by agent" followed by the token name. Dates for planned entries must be in the future (`not_future`).
- Tool errors carry a `code`: `not_found`, `forbidden`, `bad_request`, `invalid_idempotency_key`, `invalid_date`, `not_future`, `internal`, or the API's own code such as `budgets_scope_required` and `idempotency_key_reused`.

## Security notes

- Least privilege: start with `read`; add write scopes only for agents that need them.
- `delete` is separate because deletes are permanent: the row is removed, with no trash and no undo, so take a [backup](../operations.md#backups) before enabling it for an agent, and leave it off unless you need it.
- Only creates are labelled with the token name. Updates and deletes by an agent are not attributed, so give each agent its own token and keep `delete` off.
- Local only by design; see "Reaching it from another machine" for how to expose it safely.
- A token is a password: keep it in the agent's secret store, never in a repo. Revoke on any doubt.

## Troubleshooting

| Symptom | Cause |
|---|---|
| `404` on `/mcp` | Your peer address is inside `COINCRAFT_TUNNEL_CIDR` (you came through the public tunnel), or the path or the build is wrong: the path is exactly `/mcp`, and a build from before MCP was added answers 404; rebuild from the latest `main`. Run the `whoami` curl against the same host: if `/api/health` answers 200 on the same host and port but `/mcp` does not, it is the tunnel peer. |
| `403` with an empty body | A browser `Origin` header that does not match `Host` (a bridge or proxy that adds one, or rewrites `Host`). |
| `401` | Missing, wrong, expired or revoked token, or a disabled user. A password reset or disabling the user revokes all their API tokens, so an agent that suddenly gets 401 usually needs a new token. |
| `405` | The request was not a `POST`. |
| `429` | More than 120 calls in a minute on that token. |
| `isError` with `forbidden` | The token lacks the scope for that tool (a delete: `delete` plus the domain scope). |
| A tool is missing from the list | The token cannot use it (missing scope). |

**Limitation: there is no MCP access log.** Nothing is logged for MCP calls, refused or not, and updates and deletes are not attributed. The only way to cut an agent's access is to delete its token (or disable its user); do that on any doubt.
