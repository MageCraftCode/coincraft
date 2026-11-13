# Import from Toshl Finance

CoinCraft can pull your history (accounts, categories, tags, entries, budgets, rules) from **Toshl Finance** using your **personal API token** from that service. Toshl Finance is the only import service today; Settings lists import services by name, so more can be added later.

It speaks that service's API; it is not a generic importer (CSV is not covered here). If you have no Toshl Finance account, ignore this page.

1. Settings, **Import services** tab: paste your Toshl Finance token (stored encrypted, write-only). The card links to the service's page on creating a token.
2. **Import data** page, "Import from Toshl Finance": preview, optionally merge source categories, start. It runs in the background and shows status and counts. Running it again does not duplicate data.

The admin does not need to configure anything: the API address is built in. `COINCRAFT_IMPORT_URL` and `COINCRAFT_IMPORT_HELP_URL` only override it, for example to test against a mock (see [Configuration](../configuration.md)).

Importing CSV/XLSX files from other apps is not supported.
