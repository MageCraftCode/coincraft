# Offline reading

CoinCraft can keep an explicitly downloaded, read-only copy of your entries on this device. Offline access is optional and is not a substitute for a backup.

## Set it up while online

1. Sign in while connected to your CoinCraft server.
2. In **Settings → General**, enable offline reading and download the offered period.
3. Keep the app open until the download finishes. You can also download additional periods from the period selector.

The app shell and data must have been loaded at least once while online. A first sign-in, a new device, or a period that has not been downloaded requires a connection. After a successful download, the app can show cached entries while the server is unreachable. The downloaded range and its last update time are shown in the app.

The icon next to the notifications bell shows the connection status; select it for details. It turns amber when the connection has dropped three or more times within 10 minutes, and green again after 10 minutes without drops.

A download reads several server endpoints over an interval; it is not one server-side transaction. CoinCraft publishes the local snapshot only after all requested reads succeed. If a refresh fails, the last complete local snapshot remains available and is still marked with its previous update time.

## What is available

Offline mode is read-only. You can browse downloaded entries and use local search and filters. A total is shown only when CoinCraft has an exact saved summary for the requested period; for a partial date range or filters without an exact summary, it displays entries without estimating a total. A period that is not covered is reported as unavailable.

New downloads save totals for both **Show planned** settings. Offline, the rows follow the clock (an entry whose date has passed since the download stops being planned), but the totals stay as they were at download. Refresh an older download online to get its recurring previews and totals with planned amounts.

Creating or changing entries, transfers, accounts, budgets, or other data requires the server. Offline changes are not queued or saved for later.

## Privacy and freshness

Downloaded financial data is stored in this browser's local site storage (IndexedDB). It is not encrypted by CoinCraft. Enable this only on a device and browser profile you trust; other people with access to that profile may be able to access the downloaded data. Browser storage can be cleared or evicted, so keep normal backups.

When online, refresh the downloaded periods to obtain current data and access permissions. Data viewed offline may be out of date, including changes to shared-account access made since the last refresh. Signing out or disabling offline reading removes the downloaded data from this browser. Signing in, downloading, and refreshing require a connection. If you sign out while offline, the cached copy is cleared, but the server session cannot be ended until a sign-out request reaches the server.
