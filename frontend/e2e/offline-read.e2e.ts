import { expect, test, type Page } from '@playwright/test';
import { blockOfflineApi, crAt, installOfflineApiGateForPage, makeUser, uniq } from './helpers';

test.use({ serviceWorkers: 'allow' });

const origin = (baseURL: string) => new URL(baseURL).origin;

async function post(page: Page, path: string, data: object, baseURL: string) {
	const response = await page.request.post(path, { data, headers: { origin: origin(baseURL) } });
	expect(response.ok(), await response.text()).toBe(true);
	return response.json();
}

async function openPeriodPanel(page: Page) {
	await page.locator('header button[aria-controls="accounts-panel"]:visible').last().click();
}

async function waitForCachedEntry(page: Page, description: string) {
	const profile = (await (await page.request.get('/api/me')).json()) as { id: string };
	await expect
		.poll(
			() =>
				page.evaluate(
					({ userId, description }) =>
						new Promise<boolean>((resolve) => {
							const request = indexedDB.open('coincraft-offline');
							request.onerror = () => resolve(false);
							request.onsuccess = () => {
								const db = request.result;
								const tx = db.transaction('snapshots', 'readonly');
								const rows = tx.objectStore('snapshots').getAll();
								tx.oncomplete = () => {
									db.close();
									resolve((rows.result as { userId: string; entries: { description: string }[] }[]).some((snapshot) => snapshot.userId === userId && snapshot.entries.some((entry) => entry.description === description)));
								};
							};
						}),
					{ userId: profile.id, description }
				),
			{ timeout: 20_000 }
		)
		.toBe(true);
}

test('prepared_offline_reload_reads_cached_entries_and_disables_mutations', async ({ page }, info) => {
	const baseURL = info.project.use.baseURL!;
	const consoleErrors: string[] = [];
	page.on('console', (message) => {
		if (message.type() === 'error' && !message.text().includes('net::ERR_INTERNET_DISCONNECTED')) consoleErrors.push(message.text());
	});
	page.on('pageerror', (error) => consoleErrors.push(error.message));
	await installOfflineApiGateForPage(page);
	await makeUser(page, uniq(`e2e-offline-read-${info.project.name}@example.test`));
	const account = (await post(page, '/api/accounts', { name: 'Offline read account', currency: 'CRC', type: 'bank', initial_balance: '987.6500' }, baseURL)) as { id: string };
	const category = (await post(page, '/api/categories', { name: 'Offline read category', kind: 'expense' }, baseURL)) as { id: string };
	await post(
		page,
		'/api/entries',
		{
			kind: 'expense',
			amount: '12.3400',
			account_id: account.id,
			category_id: category.id,
			occurred_at: crAt('12:00'),
			description: 'Offline read record',
			idempotency_key: crypto.randomUUID()
		},
		baseURL
	);
	const currentAccounts = (await (await page.request.get('/api/accounts')).json()) as { id: string; balance: string }[];
	const currentBalance = currentAccounts.find((item) => item.id === account.id)?.balance;
	expect(currentBalance).toBeDefined();
	await page.goto('/settings?tab=general');
	const enable = page.getByRole('checkbox', { name: /enable.*(?:local|offline).*financial.*data/i });
	await expect(enable).toBeVisible();
	await enable.check();
	await expect(page.getByRole('status')).toContainText(/offline data enabled/i);
	await page.getByRole('button', { name: /Connection status/ }).click();
	await expect(page.getByText(/Downloaded periods/)).toBeVisible({ timeout: 20_000 });
	await waitForCachedEntry(page, 'Offline read record');
	await page.goto('/');
	await expect(page.getByTestId('headline')).toBeVisible();
	await page.evaluate(() => navigator.serviceWorker.ready);
	await page.waitForFunction(() => !!navigator.serviceWorker.controller);
	const failedApi = await blockOfflineApi(page);
	if (info.project.name !== 'firefox-pwa') await page.context().setOffline(true);
	await page.reload();
	await expect(page.getByText(/Cached data/).first()).toBeVisible();
	expect(await failedApi.paths()).toContain('/api/summary');
	await expect(page.getByTestId('headline')).toBeVisible();
	expect(await page.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth)).toBe(true);
	await page.screenshot({ path: info.outputPath(`offline-read-${info.project.name}.png`), fullPage: true });

	await page.goto('/expenses');
	await expect(page.getByText('Offline read record')).toBeVisible();
	await expect(page.getByText(/Cached data/).first()).toBeVisible();
	await openPeriodPanel(page);
	const panel = page.getByRole('dialog', { name: 'Period and accounts' });
	await expect(panel.getByText('Offline read account')).toBeVisible();
	await expect(panel.getByText(/Authoritative account balances captured/)).toBeVisible();
	await expect(panel).toContainText(currentBalance!.slice(0, -2));
	// Offline is read-only: neither the order nor the included set can be changed.
	await expect(panel.getByRole('button', { name: 'Reorder Offline read account by dragging' })).toBeDisabled();
	await expect(panel.getByRole('switch', { name: 'Include Offline read account' })).toBeDisabled();
	for (let month = 0; month < 3; month++) await panel.getByRole('button', { name: /Previous month/i }).click();
	await expect(page.getByText(/This period has not been downloaded; it is not an empty ledger/i).first()).toBeVisible();
	await expect(page.getByText('Offline read record')).toHaveCount(0);
	for (let month = 0; month < 3; month++) await panel.getByRole('button', { name: /Next month/i }).click();
	await expect(page.getByText('Offline read record')).toBeVisible();
	await page.getByRole('button', { name: 'Close panel' }).click();
	const methods: string[] = [];
	page.on('request', (request) => {
		if (['POST', 'PUT', 'PATCH', 'DELETE'].includes(request.method())) methods.push(request.method());
	});
	await page.getByRole('button', { name: /Offline read record/ }).click();
	await expect(page.getByRole('button', { name: /^Save/ })).toBeDisabled();
	await expect(page.getByText(/Downloaded records are read-only while offline/i)).toBeVisible();
	expect(methods).toEqual([]);

	await page.goto('/planning');
	await expect(page.getByText(/This screen is not available offline/)).toBeVisible();
	expect(consoleErrors).toEqual([]);
});

test('a_covered_subrange_shows_cached_rows_without_inventing_a_summary', async ({ page }, info) => {
	const baseURL = info.project.use.baseURL!;
	await installOfflineApiGateForPage(page);
	await makeUser(page, uniq(`e2e-offline-subrange-${info.project.name}@example.test`));
	const account = (await post(page, '/api/accounts', { name: 'Offline subrange account', currency: 'CRC', type: 'bank', initial_balance: '0' }, baseURL)) as { id: string };
	const category = (await post(page, '/api/categories', { name: 'Offline subrange category', kind: 'expense' }, baseURL)) as { id: string };
	const targetAt = crAt('12:00');
	const targetDate = targetAt.slice(0, 10);
	// The day before leaves the month on the 1st, so the neighbour is the next day then.
	const outsideDate = new Date(Date.parse(`${targetDate}T00:00:00Z`) + (targetDate.endsWith('-01') ? 1 : -1) * 86_400_000).toISOString().slice(0, 10);
	await post(
		page,
		'/api/entries',
		{
			kind: 'expense',
			amount: '12.3400',
			account_id: account.id,
			category_id: category.id,
			occurred_at: targetAt,
			description: 'Offline covered target',
			idempotency_key: crypto.randomUUID()
		},
		baseURL
	);
	await post(
		page,
		'/api/entries',
		{
			kind: 'expense',
			amount: '45.6700',
			account_id: account.id,
			category_id: category.id,
			occurred_at: `${outsideDate}T12:00`,
			description: 'Offline outside subrange',
			idempotency_key: crypto.randomUUID()
		},
		baseURL
	);
	await page.goto('/settings?tab=general');
	await page.getByRole('checkbox', { name: /enable.*(?:local|offline).*financial.*data/i }).check();
	await expect(page.getByRole('status')).toContainText(/offline data enabled/i);
	await page.goto('/expenses');
	await expect(page.getByText('Offline covered target')).toBeVisible();
	await expect(page.getByText('Offline outside subrange')).toBeVisible();
	await waitForCachedEntry(page, 'Offline covered target'); // opting in downloads in the background
	const failedApi = await blockOfflineApi(page);
	if (info.project.name !== 'firefox-pwa') await page.context().setOffline(true);
	await openPeriodPanel(page);
	const panel = page.getByRole('dialog', { name: 'Period and accounts' });
	await panel.getByRole('button', { name: 'Range', exact: true }).click();
	await panel.getByLabel('From').fill(targetDate);
	await panel.getByLabel('To').fill(targetDate);
	await page.getByRole('button', { name: 'Close panel' }).click();
	expect(await failedApi.paths()).toEqual(expect.arrayContaining(['/api/summary', '/api/entries']));
	await expect(page.getByText(/no matching authoritative total was captured/i)).toBeVisible();
	await expect(page.getByText('Offline covered target')).toBeVisible();
	await expect(page.getByText('Offline outside subrange')).toHaveCount(0);
	await page.getByRole('button', { name: 'Search' }).click();
	await page.getByRole('searchbox').fill('covered target');
	await expect(page.getByText('Offline covered target')).toBeVisible();
	await expect(page.getByText('Offline outside subrange')).toHaveCount(0);
});

test('reconnect_refreshes_authoritative_snapshot_with_new_rows_and_deletions', async ({ page }, info) => {
	const baseURL = info.project.use.baseURL!;
	await installOfflineApiGateForPage(page);
	await makeUser(page, uniq(`e2e-offline-reconnect-${info.project.name}@example.test`));
	const account = (await post(page, '/api/accounts', { name: 'Offline reconnect account', currency: 'CRC', type: 'bank', initial_balance: '0' }, baseURL)) as { id: string };
	const category = (await post(page, '/api/categories', { name: 'Offline reconnect category', kind: 'expense' }, baseURL)) as { id: string };
	const initial = (await post(
		page,
		'/api/entries',
		{
			kind: 'expense',
			amount: '3.2500',
			account_id: account.id,
			category_id: category.id,
			occurred_at: crAt('12:00'),
			description: 'Offline old row',
			idempotency_key: crypto.randomUUID()
		},
		baseURL
	)) as { id: string };
	await page.goto('/settings?tab=general');
	const enable = page.getByRole('checkbox', { name: /enable.*(?:local|offline).*financial.*data/i });
	await expect(enable).toBeVisible();
	await enable.check();
	await expect(page.getByRole('status')).toContainText(/offline data enabled/i);
	await expect(page.getByRole('button', { name: /Connection status/ })).toBeVisible();
	await page.goto('/expenses');
	await expect(page.getByText('Offline old row')).toBeVisible({ timeout: 20_000 });
	const profile = (await (await page.request.get('/api/me')).json()) as { id: string };
	await expect
		.poll(
			() =>
				page.evaluate(
					({ userId, entryId }) =>
						new Promise<boolean>((resolve) => {
							const request = indexedDB.open('coincraft-offline');
							request.onerror = () => resolve(false);
							request.onsuccess = () => {
								const db = request.result;
								const tx = db.transaction('snapshots', 'readonly');
								const rows = tx.objectStore('snapshots').getAll();
								tx.oncomplete = () => {
									db.close();
									resolve((rows.result as { userId: string; entries: { id: string }[] }[]).some((snapshot) => snapshot.userId === userId && snapshot.entries.some((entry) => entry.id === entryId)));
								};
							};
						}),
					{ userId: profile.id, entryId: initial.id }
				),
			{ timeout: 20_000 }
		)
		.toBe(true);
	await page.goto('/');
	await page.evaluate(() => navigator.serviceWorker.ready);
	await page.waitForFunction(() => !!navigator.serviceWorker.controller);
	await page.goto('/expenses');
	const failedApi = await blockOfflineApi(page);
	if (info.project.name !== 'firefox-pwa') await page.context().setOffline(true);
	await page.reload();
	await expect(page.getByText('Offline old row')).toBeVisible();
	await expect(page.getByText(/Cached data/).first()).toBeVisible();
	expect(await failedApi.paths()).toContain('/api/entries');

	const next = (await post(
		page,
		'/api/entries',
		{
			kind: 'expense',
			amount: '8.7600',
			account_id: account.id,
			category_id: category.id,
			occurred_at: crAt('12:00'),
			description: 'Offline new row',
			idempotency_key: crypto.randomUUID()
		},
		baseURL
	)) as { id: string };
	const deletion = await page.request.delete(`/api/entries/${initial.id}`, { headers: { origin: origin(baseURL) } });
	expect(deletion.ok(), await deletion.text()).toBe(true);

	await failedApi.restore();
	await page.context().setOffline(false);
	await page.goto('/expenses');
	await expect(page.getByText('Offline new row')).toBeVisible({ timeout: 20_000 });
	await expect(page.getByText('Offline old row')).toHaveCount(0);
	await expect
		.poll(
			() =>
				page.evaluate(
					({ userId, newId, oldId }) =>
						new Promise<boolean>((resolve) => {
							const request = indexedDB.open('coincraft-offline');
							request.onerror = () => resolve(false);
							request.onsuccess = () => {
								const db = request.result;
								const tx = db.transaction('snapshots', 'readonly');
								const rows = tx.objectStore('snapshots').getAll();
								tx.oncomplete = () => {
									db.close();
									resolve((rows.result as { userId: string; entries: { id: string }[] }[]).some((snapshot) => snapshot.userId === userId && snapshot.entries.some((entry) => entry.id === newId) && !snapshot.entries.some((entry) => entry.id === oldId)));
								};
							};
						}),
					{ userId: profile.id, newId: next.id, oldId: initial.id }
				),
			{ timeout: 20_000 }
		)
		.toBe(true);
	const finalFailedApi = await blockOfflineApi(page);
	if (info.project.name !== 'firefox-pwa') await page.context().setOffline(true);
	await page.reload();
	await expect(page.getByText('Offline new row')).toBeVisible();
	await expect(page.getByText('Offline old row')).toHaveCount(0);
	expect(await finalFailedApi.paths()).toContain('/api/entries');
});
