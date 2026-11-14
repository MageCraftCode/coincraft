# API tokens

Personal API tokens let scripts and [AI agents](agents-mcp.md) call CoinCraft without a browser session. They live in Settings, API tokens.

![The API tokens tab: one token with its permissions and dates, and the form for a new one](../images/api-tokens.png)

**The list** shows each token's name, its permission chips, when it was created, when it was last used and when it expires (with the days left). **Revoke** asks for confirmation and takes effect at once: any script using it gets an authorization error. Tokens also stop working when the user is disabled or changes their password or email.

**Create one** with a name, the permissions and a lifetime (the form defaults to 90 days; the API accepts 1 to 365 and requires one):
- **Read** is always included: accounts, entries, budgets and plans.
- **Entries** (`entries:write`): create and edit expenses, incomes and transfers.
- **Planning** (`budgets:write`): budgets, recurring rules and planned entries.
- **Accounts** (`accounts:write`): create and edit accounts (name, type, opening balance, balance limit, archive). It never deletes or shares an account, and you can only edit accounts you own.
- **Categories** (`categories:write`): create categories and tags only; it never edits, merges or deletes them.
- **Delete** (`delete`, off by default): needed on top of the permission for whatever is deleted. Give it only to an agent that must delete.

Scopes are enforced on the whole API, not only on MCP.

![The Token created dialog with the token, a Copy button and a ready-made Claude Code command](../images/api-token-created.png)

The token (`cc_...`) is shown **once**, in a dialog with a **Copy** button and the ready-to-paste `claude mcp add ...` command for Claude Code (copy it with **Copy command**). The command uses the address you opened the app at, so for a LAN or public name check that it is the address your agent can reach (`https://coincraft.example.lan/mcp`, see [Agents](agents-mcp.md#reaching-it-from-another-machine)); the screenshot was taken on a test server at `127.0.0.1:8095`, with a placeholder token. The dialog's note "works only on the local network" is advice: the app itself only refuses the tunnel peer, so block `/mcp` on any public proxy yourself. Closing the dialog before copying asks you to confirm. Only a hash is stored, so a lost token cannot be shown again: revoke it and create another.

Send it as `Authorization: Bearer cc_...`. Agents can use a token through [MCP](agents-mcp.md), unless an admin has switched MCP off (then `/mcp` answers `404`). The API is described by an OpenAPI document: `coincraft-cli openapi` prints it (no database or secrets needed); the committed copy is `frontend/src/lib/api/openapi.json` in the source tree.
