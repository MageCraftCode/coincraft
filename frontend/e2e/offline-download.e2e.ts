import { expect, test, type Page } from '@playwright/test';
import { crAt, crToday, makeUser, PW, uniq } from './helpers';

const origin = (baseURL: string) => new URL(baseURL).origin;

async function post(page: Page, path: string, data: object, baseURL: string) {
	const response = await page.request.post(path, { data, headers: { origin: origin(baseURL) } });
	expect(response.ok(), await response.text()).toBe(true);
	return response.json();
}

test('offline_download_publishes_full_financial_month_snapshot', async ({ page }, info) => {
	const baseURL = info.project.use.baseURL!;
	await makeUser(page, uniq(`e2e-offline-download-${info.project.name}@example.test`));
	const account = (await post(page, '/api/accounts', { name: 'Offline QA account', currency: 'CRC', type: 'bank', initial_balance: '123.4500' }, baseURL)) as { id: string };
	const category = (await post(page, '/api/categories', { name: 'Offline QA category', kind: 'expense' }, baseURL)) as { id: string };
	const occurredAt = crAt('00:00');
	expect(occurredAt.slice(0, 10)).toBe(crToday());
	for (let index = 0; index < 105; index++) {
		await post(
			page,
			'/api/entries',
			{
				kind: 'expense',
				amount: '1.2300',
				account_id: account.id,
				category_id: category.id,
				occurred_at: occurredAt,
				description: `Offline QA row ${index}`,
				idempotency_key: crypto.randomUUID()
			},
			baseURL
		);
	}
	const authoritativeAccounts = (await (await page.request.get('/api/accounts')).json()) as { id: string; balance: string }[];
	const authoritativeBalance = authoritativeAccounts.find((item) => item.id === account.id)?.balance;
	expect(authoritativeBalance).toBeDefined();

	await page.goto('/settings?tab=general');
	const enable = page.getByRole('checkbox', { name: /enable.*(?:local|offline).*financial.*data/i });
	await expect(enable).toBeVisible();
	await enable.check();
	await expect(page.getByRole('status')).toContainText(/offline data enabled/i);
	const profile = (await (await page.request.get('/api/me')).json()) as { id: string };
	await expect
		.poll(
			() =>
				page.evaluate(
					(userId) =>
						new Promise<number | null>((resolve) => {
							const request = indexedDB.open('coincraft-offline');
							request.onerror = () => resolve(null);
							request.onsuccess = () => {
								const db = request.result;
								if (!db.objectStoreNames.contains('snapshots')) return resolve(null);
								const tx = db.transaction('snapshots', 'readonly');
								const get = tx.objectStore('snapshots').getAll();
								tx.oncomplete = () => {
									db.close();
									resolve((get.result as { userId: string; entries: { description: string; amount: string }[] }[])
										.filter((snapshot) => snapshot.userId === userId)
										.find((snapshot) => snapshot.entries.some((entry) => entry.description === 'Offline QA row 104'))?.entries.length ?? null);
								};
								tx.onerror = () => resolve(null);
							};
						}),
					profile.id
				),
			{ timeout: 20_000 }
		)
		.toBe(105);

	const snapshot = await page.evaluate(
		({ userId, row }) =>
			new Promise<{ entries: { description: string; amount: string }[]; summary: { expenses: string }; accounts: { id: string; balance: string }[] }>((resolve, reject) => {
				const request = indexedDB.open('coincraft-offline');
				request.onerror = () => reject(request.error);
				request.onsuccess = () => {
					const db = request.result;
					const tx = db.transaction('snapshots', 'readonly');
					const get = tx.objectStore('snapshots').getAll();
					tx.oncomplete = () => {
						const snapshot = (get.result as { userId: string; entries: { description: string; amount: string }[]; summary: { expenses: string }; accounts: { id: string; balance: string }[] }[]).find((item) => item.userId === userId && item.entries.some((entry) => entry.description === row));
						db.close();
						if (!snapshot) return reject(new Error('No current-period snapshot for the active user'));
						resolve(snapshot);
					};
				};
			}),
		{ userId: profile.id, row: 'Offline QA row 104' }
	);
	expect(snapshot.entries).toHaveLength(105);
	expect(snapshot.entries[0].amount).toBe('-1.2300');
	expect(snapshot.summary.expenses).toBe('129.15');
	expect(snapshot.accounts.find((item) => item.id === account.id)?.balance).toBe(authoritativeBalance);
});

test('rolling_refresh_failure_keeps_complete_data_and_extra_month', async ({ page }, info) => {
	const baseURL = info.project.use.baseURL!;
	await makeUser(page, uniq(`e2e-offline-extra-${info.project.name}@example.test`));
	const account = (await post(page, '/api/accounts', { name: 'Offline extra account', currency: 'CRC', type: 'bank', initial_balance: '0' }, baseURL)) as { id: string };
	const category = (await post(page, '/api/categories', { name: 'Offline extra category', kind: 'expense' }, baseURL)) as { id: string };
	const today = crToday();
	const oldMonth = new Date(Date.UTC(Number(today.slice(0, 4)), Number(today.slice(5, 7)) - 6, 1)).toISOString().slice(0, 7);
	await post(
		page,
		'/api/entries',
		{
			kind: 'expense',
			amount: '4.5000',
			account_id: account.id,
			category_id: category.id,
			occurred_at: `${oldMonth}-10T12:00`,
			description: 'Offline QA extra row',
			idempotency_key: crypto.randomUUID()
		},
		baseURL
	);
	await page.goto('/settings?tab=general');
	const enable = page.getByRole('checkbox', { name: /enable.*(?:local|offline).*financial.*data/i });
	await expect(enable).toBeVisible();
	await enable.check();
	await expect(page.getByRole('status')).toContainText(/offline data enabled/i);
	await page.getByRole('button', { name: /Connection status/ }).click();
	await expect(page.getByText(/Downloaded periods/)).toBeVisible({ timeout: 20_000 });
	await page.getByRole('textbox', { name: 'Financial month' }).fill(oldMonth);
	await page.getByRole('button', { name: 'Download another month' }).click();

	const profile = (await (await page.request.get('/api/me')).json()) as { id: string };
	const hasExtra = () =>
		page.evaluate(
			({ userId, month }) =>
				new Promise<boolean>((resolve) => {
					const request = indexedDB.open('coincraft-offline');
					request.onerror = () => resolve(false);
					request.onsuccess = () => {
						const db = request.result;
						const tx = db.transaction(['snapshots', 'coverage'], 'readonly');
						const snapshots = tx.objectStore('snapshots').getAll();
						const coverage = tx.objectStore('coverage').get(userId);
						tx.oncomplete = () => {
							const matching = (snapshots.result as { userId: string; from: string; entries: { description: string }[] }[]).some(
								(snapshot) => snapshot.userId === userId && snapshot.from.startsWith(month) && snapshot.entries.some((entry) => entry.description === 'Offline QA extra row')
							);
							const extraRange = (coverage.result?.ranges ?? []).some((range: { kind: string; from: string }) => range.kind === 'extra' && range.from.startsWith(month));
							db.close();
							resolve(matching && extraRange);
						};
						tx.onerror = () => resolve(false);
					};
				}),
			{ userId: profile.id, month: oldMonth }
		);
	await expect.poll(hasExtra, { timeout: 20_000 }).toBe(true);

	const firstSnapshot = await page.evaluate(
		({ userId, month }) =>
			new Promise<{ key: string; entries: { description: string }[] }>((resolve, reject) => {
				const request = indexedDB.open('coincraft-offline');
				request.onerror = () => reject(request.error);
				request.onsuccess = () => {
					const db = request.result;
					const tx = db.transaction('snapshots', 'readonly');
					const rows = tx.objectStore('snapshots').getAll();
					tx.oncomplete = () => {
						const current = (rows.result as { userId: string; from: string; kind: string; key: string; entries: { description: string }[] }[]).find(
							(row) => row.userId === userId && row.kind === 'rolling' && row.from.startsWith(month)
						);
						db.close();
						if (!current) return reject(new Error('Current rolling period was not stored'));
						resolve(current);
					};
				};
			}),
		{ userId: profile.id, month: today.slice(0, 7) }
	);
	await post(
		page,
		'/api/entries',
		{
			kind: 'expense',
			amount: '2.0000',
			account_id: account.id,
			category_id: category.id,
			occurred_at: crAt('12:00'),
			description: 'Offline QA not yet downloaded',
			idempotency_key: crypto.randomUUID()
		},
		baseURL
	);
	await page.route('**/api/entries?*', (route) =>
		route.fulfill({ status: 503, contentType: 'application/json', body: JSON.stringify({ code: 'internal', message: 'unavailable' }) })
	);
	await page.getByRole('button', { name: 'Refresh downloaded periods' }).click();
	await expect(page.getByRole('alert')).toContainText(/last refresh did not complete/i);
	const retained = await page.evaluate(
		({ userId, key, month }) =>
			new Promise<{ entries: { description: string }[]; hasExtra: boolean }>((resolve, reject) => {
				const request = indexedDB.open('coincraft-offline');
				request.onerror = () => reject(request.error);
				request.onsuccess = () => {
					const db = request.result;
					const tx = db.transaction(['snapshots', 'coverage'], 'readonly');
					const snapshotRequest = tx.objectStore('snapshots').get(key);
					const coverageRequest = tx.objectStore('coverage').get(userId);
					tx.oncomplete = () => {
						db.close();
						resolve({
							entries: snapshotRequest.result.entries,
							hasExtra: coverageRequest.result.ranges.some((range: { kind: string; from: string }) => range.kind === 'extra' && range.from.startsWith(month))
						});
					};
				};
			}),
		{ userId: profile.id, key: firstSnapshot.key, month: oldMonth }
	);
	expect(retained.entries.map((entry) => entry.description)).not.toContain('Offline QA not yet downloaded');
	expect(retained.hasExtra).toBe(true);
});

test('rolling_refresh_never_prunes_pending_outbox_records', async ({ page }, info) => {
	await makeUser(page, uniq(`e2e-offline-outbox-sentinel-${info.project.name}@example.test`));
	await page.goto('/settings?tab=general');
	await page.getByRole('checkbox', { name: /enable.*(?:local|offline).*financial.*data/i }).check();
	await expect(page.getByRole('status')).toContainText(/offline data enabled/i);
	const profile = (await (await page.request.get('/api/me')).json()) as { id: string };
	await page.getByRole('button', { name: /Connection status/ }).click();
	await expect(page.getByText(/Downloaded periods/)).toBeVisible({ timeout: 20_000 });
	await page.evaluate(
		(userId) =>
			new Promise<void>((resolve, reject) => {
				const request = indexedDB.open('coincraft-offline');
				request.onerror = () => reject(request.error);
				request.onsuccess = () => {
					const db = request.result;
					const tx = db.transaction('outbox', 'readwrite');
					tx.objectStore('outbox').put({ id: 'pending-sentinel', userId, state: 'pending' });
					tx.oncomplete = () => {
						db.close();
						resolve();
					};
					tx.onerror = () => reject(tx.error);
				};
			}),
		profile.id
	);
	await page.getByRole('button', { name: 'Refresh downloaded periods' }).click();
	await expect(page.getByRole('status').filter({ hasText: /Refreshing offline data/i })).toBeVisible();
	await expect
		.poll(
			() =>
				page.evaluate(
					(userId) =>
						new Promise<boolean>((resolve, reject) => {
							const request = indexedDB.open('coincraft-offline');
							request.onerror = () => reject(request.error);
							request.onsuccess = () => {
								const db = request.result;
								const tx = db.transaction('outbox', 'readonly');
								const sentinel = tx.objectStore('outbox').get('pending-sentinel');
								tx.oncomplete = () => {
									db.close();
									resolve(sentinel.result?.userId === userId && sentinel.result?.state === 'pending');
								};
								tx.onerror = () => reject(tx.error);
							};
						}),
					profile.id
				),
			{ timeout: 20_000 }
		)
		.toBe(true);
});

test('refresh_removes_revoked_shared_data_from_retained_extra_periods', async ({ page }, info) => {
	const baseURL = info.project.use.baseURL!;
	const headers = { origin: origin(baseURL) };
	const owner = uniq(`e2e-offline-share-owner-${info.project.name}@example.test`);
	const viewer = uniq(`e2e-offline-share-viewer-${info.project.name}@example.test`);
	await makeUser(page, owner);
	const account = (await post(page, '/api/accounts', { name: 'Revoked shared account', currency: 'CRC', type: 'bank', initial_balance: '0' }, baseURL)) as { id: string };
	const category = (await post(page, '/api/categories', { name: 'Revoked shared category', kind: 'expense' }, baseURL)) as { id: string };
	const today = crToday();
	const oldMonth = new Date(Date.UTC(Number(today.slice(0, 4)), Number(today.slice(5, 7)) - 6, 1)).toISOString().slice(0, 7);
	await post(
		page,
		'/api/entries',
		{
			kind: 'expense',
			amount: '19.2500',
			account_id: account.id,
			category_id: category.id,
			occurred_at: `${oldMonth}-10T12:00`,
			description: 'Revoked shared private row',
			idempotency_key: crypto.randomUUID()
		},
		baseURL
	);
	await makeUser(page, viewer);
	const viewerProfile = (await (await page.request.get('/api/me')).json()) as { id: string };
	const ownerLogin = await page.request.post('/api/auth/login', { data: { email: owner, password: PW }, headers });
	expect(ownerLogin.ok(), await ownerLogin.text()).toBe(true);
	const grant = await page.request.put(`/api/accounts/${account.id}/shares`, { data: { email: viewer, permission: 'view' }, headers });
	expect(grant.ok(), await grant.text()).toBe(true);
	const viewerLogin = await page.request.post('/api/auth/login', { data: { email: viewer, password: PW }, headers });
	expect(viewerLogin.ok(), await viewerLogin.text()).toBe(true);

	await page.goto('/settings?tab=general');
	await page.getByRole('checkbox', { name: /enable.*(?:local|offline).*financial.*data/i }).check();
	await expect(page.getByRole('status')).toContainText(/offline data enabled/i);
	await page.getByRole('button', { name: /Connection status/ }).click();
	await page.getByText(/Downloaded periods/).waitFor();
	await page.getByRole('textbox', { name: 'Financial month' }).fill(oldMonth);
	await page.getByRole('button', { name: 'Download another month' }).click();
	const viewerId = viewerProfile.id;
	const retained = () =>
		page.evaluate(
			({ userId, month, description, accountId }) =>
				new Promise<{
					row: boolean;
					account: boolean;
					extra: { from: string; to: string; capturedAt: string; summary: { expenses: string } | null; hasRow: boolean } | null;
				}>((resolve, reject) => {
					const request = indexedDB.open('coincraft-offline');
					request.onerror = () => reject(request.error);
					request.onsuccess = () => {
						const db = request.result;
						const tx = db.transaction('snapshots', 'readonly');
						const rows = tx.objectStore('snapshots').getAll();
						tx.oncomplete = () => {
							const snapshots = (rows.result as { userId: string; kind: string; from: string; to: string; capturedAt: string; summary: { expenses: string } | null; entries: { description: string }[]; accounts: { id: string }[] }[]).filter((snapshot) => snapshot.userId === userId);
							const extra = snapshots.find((snapshot) => snapshot.kind === 'extra' && snapshot.from.startsWith(month));
							db.close();
							resolve({
								row: snapshots.some((snapshot) => snapshot.entries.some((entry) => entry.description === description)),
								account: snapshots.some((snapshot) => snapshot.accounts.some((item) => item.id === accountId)),
								extra: extra ? { from: extra.from, to: extra.to, capturedAt: extra.capturedAt, summary: extra.summary, hasRow: extra.entries.some((entry) => entry.description === description) } : null
							});
						};
						tx.onerror = () => reject(tx.error);
					};
				}),
			{ userId: viewerId, month: oldMonth, description: 'Revoked shared private row', accountId: account.id }
		);
	await expect.poll(async () => (await retained()).row, { timeout: 20_000 }).toBe(true);
	const before = await retained();
	expect(before.account).toBe(true);
	expect(before.extra?.hasRow).toBe(true);

	const ownerAgain = await page.request.post('/api/auth/login', { data: { email: owner, password: PW }, headers });
	expect(ownerAgain.ok(), await ownerAgain.text()).toBe(true);
	const revoke = await page.request.delete(`/api/accounts/${account.id}/shares/${viewerId}`, { headers });
	expect(revoke.ok(), await revoke.text()).toBe(true);
	const viewerAgain = await page.request.post('/api/auth/login', { data: { email: viewer, password: PW }, headers });
	expect(viewerAgain.ok(), await viewerAgain.text()).toBe(true);
	await page.reload();
	await expect
		.poll(
			async () => {
				const state = await retained();
				return !state.row && !state.account && !state.extra?.hasRow && state.extra?.capturedAt !== before.extra?.capturedAt;
			},
			{ timeout: 20_000 }
		)
		.toBe(true);
	const after = await retained();
	expect(after.extra?.summary).not.toBeNull();
	const authoritative = await page.request.get(`/api/summary?from=${encodeURIComponent(after.extra!.from)}&to=${encodeURIComponent(after.extra!.to)}`);
	expect(authoritative.ok(), await authoritative.text()).toBe(true);
	expect(after.extra?.summary?.expenses).toBe(((await authoritative.json()) as { expenses: string }).expenses);
});
