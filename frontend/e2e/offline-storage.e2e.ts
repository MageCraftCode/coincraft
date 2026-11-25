import { expect, test, type Page } from '@playwright/test';
import { ADMIN, blockOfflineApi, crAt, HASH_WAIT, installOfflineApiGateForPage, makeUser, PW, uniq } from './helpers';

test.use({ serviceWorkers: 'allow' });

async function waitForCachedEntry(page: Page, description: string) {
	await expect
		.poll(() =>
			page.evaluate(
				(description) =>
					new Promise<boolean>((resolve) => {
						const request = indexedDB.open('coincraft-offline');
						request.onsuccess = () => {
							const rows = request.result.transaction('snapshots', 'readonly').objectStore('snapshots').getAll();
							rows.onsuccess = () => {
								request.result.close();
								resolve((rows.result as { entries: { description: string }[] }[]).some((snapshot) => snapshot.entries.some((entry) => entry.description === description)));
							};
						};
					}),
				description
			)
		)
		.toBe(true);
}

test('offline_storage_requires_opt_in_and_discloses_unencrypted_local_data', async ({ page }, info) => {
	await makeUser(page, uniq(`e2e-offline-storage-${info.project.name}@example.test`));
	await page.goto('/settings?tab=general');

	const enableName = /enable.*(?:local|offline).*financial.*data/i;
	const enableControl = page
		.getByRole('checkbox', { name: enableName })
		.or(page.getByRole('switch', { name: enableName }));
	await expect(enableControl).toBeVisible();
	await expect(enableControl).toBeEnabled();
	await expect(enableControl).not.toBeChecked();

	await expect(
		page.getByText(
			/(?=.*browser profile)(?=.*(?:retains?|stores?|keeps?))(?=.*sensitive)(?=.*downloaded financial (?:records|data))(?=.*(?:not encrypted by CoinCraft|CoinCraft does not encrypt))/is
		)
	).toBeVisible();
});

test('offline_opt_in_persists_allowlisted_profile_after_reopen', async ({ page }, info) => {
	await makeUser(page, uniq(`e2e-offline-storage-reopen-${info.project.name}@example.test`));
	const profileResponse = await page.request.get('/api/me');
	expect(profileResponse.ok()).toBe(true);
	const profile = (await profileResponse.json()) as { id: string };
	await page.goto('/settings?tab=general');
	const enable = page.getByRole('checkbox', { name: /enable.*(?:local|offline).*financial.*data/i });
	await expect(enable).toBeVisible();
	await enable.check();
	await expect(page.getByRole('status')).toContainText(/offline data enabled/i);

	const stored = await page.evaluate(
		(userId) =>
			new Promise<{ version: number; stores: string[]; profile: Record<string, unknown> | undefined; enabled: boolean }>((resolve, reject) => {
				const request = indexedDB.open('coincraft-offline');
				request.onerror = () => reject(request.error);
				request.onsuccess = () => {
					const db = request.result;
					const tx = db.transaction(['profiles', 'preferences'], 'readonly');
					const profileRequest = tx.objectStore('profiles').get(userId);
					const preferenceRequest = tx.objectStore('preferences').get(userId);
					tx.oncomplete = () => {
						resolve({
							version: db.version,
							stores: [...db.objectStoreNames],
							profile: profileRequest.result,
							enabled: preferenceRequest.result?.enabled === true
						});
						db.close();
					};
					tx.onerror = () => reject(tx.error);
				};
			}),
		profile.id
	);
	expect(stored.version).toBe(1);
	expect(stored.stores).toEqual(expect.arrayContaining(['profiles', 'preferences', 'coverage', 'snapshots', 'outbox']));
	expect(stored.enabled).toBe(true);
	expect(stored.profile).toMatchObject({ userId: profile.id, language: 'en', timezone: 'America/Costa_Rica' });
	expect(stored.profile).not.toHaveProperty('email');
	expect(stored.profile).not.toHaveProperty('password');
	expect(stored.profile).not.toHaveProperty('token');

	await page.reload();
	await expect(page.getByRole('checkbox', { name: /enable.*(?:local|offline).*financial.*data/i })).toBeChecked();
});

test('a_pending_persistence_prompt_does_not_block_offline_opt_in', async ({ page }, info) => {
	await page.addInitScript(() => {
		Object.defineProperty(navigator.storage, 'persist', { configurable: true, value: () => new Promise<boolean>(() => {}) });
	});
	await makeUser(page, uniq(`e2e-offline-persistence-pending-${info.project.name}@example.test`));
	await page.goto('/settings?tab=general');
	await page.getByRole('checkbox', { name: /enable.*(?:local|offline).*financial.*data/i }).check();
	await expect(page.getByRole('status').filter({ hasText: /offline data enabled/i })).toBeVisible({ timeout: 5_000 });
	await expect(page.getByRole('checkbox', { name: /enable.*(?:local|offline).*financial.*data/i })).toBeChecked();
});

test('offline_storage_failure_never_confirms_opt_in', async ({ page }, info) => {
	await page.addInitScript(() => {
		Object.defineProperty(window, 'indexedDB', {
			configurable: true,
			value: { open: () => { throw new DOMException('Storage blocked', 'SecurityError'); } }
		});
	});
	await makeUser(page, uniq(`e2e-offline-storage-failure-${info.project.name}@example.test`));
	await page.goto('/settings?tab=general');
	const enable = page.getByRole('checkbox', { name: /enable.*(?:local|offline).*financial.*data/i });
	await expect(enable).toBeVisible();
	await enable.click();
	await expect(page.getByRole('alert')).toContainText(/Offline storage failed/i);
	await expect(enable).not.toBeChecked();
	await expect(page.getByRole('status')).toHaveCount(0);
});

test('offline_storage_transaction_abort_never_confirms_opt_in', async ({ page }, info) => {
	await page.addInitScript(() => {
		let writes = 0;
		const transaction = IDBDatabase.prototype.transaction;
		IDBDatabase.prototype.transaction = function (stores, mode, options) {
			const tx = transaction.call(this, stores, mode, options);
			if (mode === 'readwrite' && stores.includes('profiles') && ++writes === 2) queueMicrotask(() => tx.abort());
			return tx;
		};
	});
	await makeUser(page, uniq(`e2e-offline-storage-abort-${info.project.name}@example.test`));
	await page.goto('/settings?tab=general');
	const enable = page.getByRole('checkbox', { name: /enable.*(?:local|offline).*financial.*data/i });
	await expect(enable).toBeVisible();
	await enable.click();
	await expect(page.getByRole('alert')).toContainText(/Offline storage failed/i);
	await expect(enable).not.toBeChecked();
	await expect(page.getByRole('status')).toHaveCount(0);
});

test('offline_storage_quota_error_never_confirms_opt_in', async ({ page }, info) => {
	await page.addInitScript(() => {
		const put = IDBObjectStore.prototype.put;
		IDBObjectStore.prototype.put = function (value, key) {
			if (this.name === 'profiles') throw new DOMException('Quota exceeded', 'QuotaExceededError');
			return put.call(this, value, key);
		};
	});
	await makeUser(page, uniq(`e2e-offline-quota-${info.project.name}@example.test`));
	await page.goto('/settings?tab=general');
	const enable = page.getByRole('checkbox', { name: /enable.*(?:local|offline).*financial.*data/i });
	await enable.click();
	await expect(page.getByRole('alert')).toContainText(/Offline storage failed/i);
	await expect(enable).not.toBeChecked();
	await expect(page.getByRole('status')).toHaveCount(0);
});

test('evicted_offline_storage_never_looks_like_a_saved_empty_ledger', async ({ page }, info) => {
	const baseURL = info.project.use.baseURL!;
	await installOfflineApiGateForPage(page);
	await makeUser(page, uniq(`e2e-offline-eviction-${info.project.name}@example.test`));
	const accountResponse = await page.request.post(
		'/api/accounts',
		{ data: { name: 'Evicted account', currency: 'CRC', type: 'bank', initial_balance: '0' }, headers: { origin: new URL(baseURL).origin } }
	);
	expect(accountResponse.ok(), await accountResponse.text()).toBe(true);
	const account = (await accountResponse.json()) as { id: string };
	const categoryResponse = await page.request.post(
		'/api/categories',
		{ data: { name: 'Evicted category', kind: 'expense' }, headers: { origin: new URL(baseURL).origin } }
	);
	expect(categoryResponse.ok(), await categoryResponse.text()).toBe(true);
	const category = (await categoryResponse.json()) as { id: string };
	const entryResponse = await page.request.post(
		'/api/entries',
		{
			data: { kind: 'expense', amount: '3.5000', account_id: account.id, category_id: category.id, occurred_at: crAt('12:00'), description: 'Evicted private row', idempotency_key: crypto.randomUUID() },
			headers: { origin: new URL(baseURL).origin }
		}
	);
	expect(entryResponse.ok(), await entryResponse.text()).toBe(true);
	await page.goto('/settings?tab=general');
	await page.getByRole('checkbox', { name: /enable.*(?:local|offline).*financial.*data/i }).check();
	await expect(page.getByRole('status')).toContainText(/offline data enabled/i);
	await page.goto('/expenses');
	await expect(page.getByText('Evicted private row')).toBeVisible();
	await page.goto('/');
	await page.evaluate(() => navigator.serviceWorker.ready);
	await page.waitForFunction(() => !!navigator.serviceWorker.controller);
	await page.goto('/login');
	await page.evaluate(
		() =>
			new Promise<void>((resolve, reject) => {
				const request = indexedDB.open('coincraft-offline');
				request.onerror = () => reject(request.error);
				request.onsuccess = () => {
					const db = request.result;
					const stores = [...db.objectStoreNames];
					const tx = db.transaction(stores, 'readwrite');
					for (const store of stores) tx.objectStore(store).clear();
					tx.oncomplete = () => {
						db.close();
						resolve();
					};
					tx.onabort = tx.onerror = () => {
						db.close();
						reject(tx.error);
					};
				};
			})
	);
	const failedApi = await blockOfflineApi(page);
	await page.evaluate(() => fetch('/api/me').catch(() => undefined));
	expect(await failedApi.paths()).toContain('/api/me');
	if (info.project.name !== 'firefox-pwa') await page.context().setOffline(true);
	await page.goto('/expenses');
	await expect(page.getByText(/This period has not been downloaded; it is not an empty ledger/i).first()).toBeVisible();
	await expect(page.getByText('Evicted private row')).toHaveCount(0);
});

/** A signed-in owner with offline data on and one entry already cached on this device. */
async function prepareOwner(page: Page, baseURL: string, email: string, description: string) {
	await makeUser(page, uniq(email));
	const headers = { origin: new URL(baseURL).origin };
	const post = async (path: string, data: object) => {
		const response = await page.request.post(path, { data, headers });
		expect(response.ok(), await response.text()).toBe(true);
		return (await response.json()) as { id: string };
	};
	const account = await post('/api/accounts', { name: 'Private offline account', currency: 'CRC', type: 'bank', initial_balance: '0' });
	const category = await post('/api/categories', { name: 'Private offline category', kind: 'expense' });
	await post('/api/entries', { kind: 'expense', amount: '6.7500', account_id: account.id, category_id: category.id, occurred_at: crAt('12:00'), description, idempotency_key: crypto.randomUUID() });
	await page.goto('/settings?tab=general');
	await page.getByRole('checkbox', { name: /enable.*(?:local|offline).*financial.*data/i }).check();
	await expect(page.getByRole('status')).toContainText(/offline data enabled/i);
	await page.goto('/expenses');
	await expect(page.getByText(description)).toBeVisible();
	await waitForCachedEntry(page, description);
	await page.evaluate(() => navigator.serviceWorker.ready);
	await page.waitForFunction(() => !!navigator.serviceWorker.controller);
}

async function expectNothingCachedShown(page: Page, description: string) {
	const unavailable = page.getByText(/This period has not been downloaded; it is not an empty ledger/i).first();
	await expect(unavailable).toBeVisible();
	// The notice also shows before a cached profile is bootstrapped: give that bootstrap (and its one retry) time to land.
	await page.waitForTimeout(1500);
	await expect(page.getByText(description)).toHaveCount(0);
	await expect(unavailable).toBeVisible();
}

test('an_invited_user_whose_first_profile_read_fails_never_sees_the_previous_user', async ({ page }, info) => {
	const baseURL = info.project.use.baseURL!;
	await installOfflineApiGateForPage(page);
	await page.addInitScript(() => {
		const next = window.fetch.bind(window);
		window.fetch = async (input, init) => {
			const path = new URL(input instanceof Request ? input.url : String(input), location.href).pathname;
			if (path === '/api/me' && sessionStorage.getItem('fail-me') === 'true') throw new TypeError('Failed to fetch');
			return next(input, init);
		};
	});
	await prepareOwner(page, baseURL, `e2e-offline-owner-${info.project.name}@example.test`, 'Private offline owner record');

	// No sign-out: an invite link is opened in the owner's browser.
	const headers = { origin: new URL(baseURL).origin };
	const login = await page.request.post('/api/auth/login', { data: { email: ADMIN, password: PW }, headers });
	expect(login.ok(), await login.text()).toBe(true);
	const invite = await page.request.post('/api/admin/invites', { headers });
	expect(invite.ok(), await invite.text()).toBe(true);
	const { token } = (await invite.json()) as { token: string };
	await page.goto(`/invite#${token}`);
	await page.getByLabel('Email').fill(uniq(`e2e-offline-other-${info.project.name}@example.test`));
	await page.getByLabel('Password').fill(PW);
	await page.evaluate(() => sessionStorage.setItem('fail-me', 'true'));
	await page.locator('form button').click();
	await expect(page).toHaveURL(/\/$/, HASH_WAIT);
	await expect(page.locator('#main')).toBeVisible();
	await expect(page.getByText('Private offline owner record')).toHaveCount(0);
	await blockOfflineApi(page);
	if (info.project.name !== 'firefox-pwa') await page.context().setOffline(true);
	await page.goto('/expenses');
	await expectNothingCachedShown(page, 'Private offline owner record');
});

test('a_dead_session_retires_the_cached_identity_until_the_owner_signs_in_again', async ({ page }, info) => {
	const baseURL = info.project.use.baseURL!;
	await installOfflineApiGateForPage(page);
	await prepareOwner(page, baseURL, `e2e-offline-expired-${info.project.name}@example.test`, 'Expired session record');
	await page.context().clearCookies();
	await page.reload();
	await expect(page).toHaveURL(/\/login/);
	await blockOfflineApi(page);
	if (info.project.name !== 'firefox-pwa') await page.context().setOffline(true);
	await page.goto('/expenses');
	await expectNothingCachedShown(page, 'Expired session record');
});

test('a_new_sign_in_with_failed_profile_load_never_bootstraps_the_previous_user', async ({ page }, info) => {
	await installOfflineApiGateForPage(page);
	const owner = uniq(`e2e-offline-identity-owner-${info.project.name}@example.test`);
	const next = uniq(`e2e-offline-identity-next-${info.project.name}@example.test`);
	await makeUser(page, owner);
	await makeUser(page, next);

	await page.goto('/login');
	await page.getByLabel('Email').fill(owner);
	await page.getByLabel('Password').fill(PW);
	await page.getByRole('button', { name: 'Sign in' }).click();
	await expect(page.getByTestId('headline')).toBeVisible();
	const baseURL = info.project.use.baseURL!;
	const headers = { origin: new URL(baseURL).origin };
	const accountResponse = await page.request.post(
		'/api/accounts',
		{ data: { name: 'Identity owner account', currency: 'CRC', type: 'bank', initial_balance: '0' }, headers }
	);
	expect(accountResponse.ok(), await accountResponse.text()).toBe(true);
	const account = (await accountResponse.json()) as { id: string };
	const categoryResponse = await page.request.post(
		'/api/categories',
		{ data: { name: 'Identity owner category', kind: 'expense' }, headers }
	);
	expect(categoryResponse.ok(), await categoryResponse.text()).toBe(true);
	const category = (await categoryResponse.json()) as { id: string };
	const entryResponse = await page.request.post(
		'/api/entries',
		{
			data: { kind: 'expense', amount: '6.7500', account_id: account.id, category_id: category.id, occurred_at: crAt('12:00'), description: 'Identity owner private record', idempotency_key: crypto.randomUUID() },
			headers
		}
	);
	expect(entryResponse.ok(), await entryResponse.text()).toBe(true);
	await page.goto('/settings?tab=general');
	await page.getByRole('checkbox', { name: /enable.*(?:local|offline).*financial.*data/i }).check();
	await expect(page.getByRole('status')).toContainText(/offline data enabled/i);
	const ownerProfile = (await (await page.request.get('/api/me')).json()) as { id: string };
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
								tx.onerror = () => resolve(false);
							};
						}),
					{ userId: ownerProfile.id, description: 'Identity owner private record' }
				),
			{ timeout: 20_000 }
		)
		.toBe(true);

	await page.goto('/login');
	await page.getByLabel('Email').fill(next);
	await page.getByLabel('Password').fill(PW);
	await page.route('**/api/me', (route) => route.fulfill({ status: 503, contentType: 'application/json', body: JSON.stringify({ code: 'internal', message: 'unavailable' }) }));
	await page.getByRole('button', { name: 'Sign in' }).click();
	await page.waitForResponse((response) => response.url().endsWith('/api/me') && response.status() === 503);
	await page.route('**/api/entries?*', (route) => route.fulfill({ status: 503, contentType: 'application/json', body: JSON.stringify({ code: 'internal', message: 'unavailable' }) }));
	await page.goto('/expenses');
	await expect(page.getByText('Identity owner private record')).toHaveCount(0);
	await page.evaluate(() => navigator.serviceWorker.ready);
	await page.waitForFunction(() => !!navigator.serviceWorker.controller);
	const failedApi = await blockOfflineApi(page);
	await page.evaluate(() => fetch('/api/me').catch(() => undefined));
	expect(await failedApi.paths()).toContain('/api/me');
	if (info.project.name !== 'firefox-pwa') await page.context().setOffline(true);
	await page.reload();
	await page.goto('/expenses');
	await expect(page.getByText('Identity owner private record')).toHaveCount(0);

	await page.context().setOffline(false);
	await failedApi.restore();
	await page.unroute('**/api/**');
	await page.unroute('**/api/me');
	await page.unroute('**/api/entries?*');
	await page.reload();
	await expect(page.getByTestId('nav-user')).toContainText(next.split('@')[0]);
	const nextProfile = (await (await page.request.get('/api/me')).json()) as { id: string };
	const activeUser = () =>
		page.evaluate(
			() =>
				new Promise<string | null>((resolve, reject) => {
					const request = indexedDB.open('coincraft-offline');
					request.onerror = () => reject(request.error);
					request.onsuccess = () => {
						const db = request.result;
						const tx = db.transaction('identity', 'readonly');
						const active = tx.objectStore('identity').get('active');
						tx.oncomplete = () => {
							db.close();
							resolve(active.result?.userId ?? null);
						};
						tx.onerror = () => reject(tx.error);
					};
				})
		);
	await expect.poll(activeUser).not.toBe(ownerProfile.id);
	const finalFailedApi = await blockOfflineApi(page);
	await page.evaluate(() => fetch('/api/me').catch(() => undefined));
	expect(await finalFailedApi.paths()).toContain('/api/me');
	if (info.project.name !== 'firefox-pwa') await page.context().setOffline(true);
	await page.reload();
	await page.goto('/expenses');
	await expect(page.getByText('Identity owner private record')).toHaveCount(0);
	expect(nextProfile.id).not.toBe(ownerProfile.id);
});

test('a_held_profile_response_cannot_restore_offline_data_after_sign_out', async ({ page }, info) => {
	const baseURL = info.project.use.baseURL!;
	const origin = new URL(baseURL).origin;
	await makeUser(page, uniq(`e2e-offline-held-me-${info.project.name}@example.test`));
	const profileResponse = await page.request.get('/api/me');
	expect(profileResponse.ok()).toBe(true);
	const profile = (await profileResponse.json()) as { id: string };
	const accountResponse = await page.request.post(
		'/api/accounts',
		{ data: { name: 'Held profile account', currency: 'CRC', type: 'bank', initial_balance: '0' }, headers: { origin } }
	);
	expect(accountResponse.ok(), await accountResponse.text()).toBe(true);
	const account = (await accountResponse.json()) as { id: string };
	const categoryResponse = await page.request.post(
		'/api/categories',
		{ data: { name: 'Held profile category', kind: 'expense' }, headers: { origin } }
	);
	expect(categoryResponse.ok(), await categoryResponse.text()).toBe(true);
	const category = (await categoryResponse.json()) as { id: string };
	const entryResponse = await page.request.post(
		'/api/entries',
		{
			data: { kind: 'expense', amount: '4.5000', account_id: account.id, category_id: category.id, occurred_at: crAt('12:00'), description: 'Held profile private record', idempotency_key: crypto.randomUUID() },
			headers: { origin }
		}
	);
	expect(entryResponse.ok(), await entryResponse.text()).toBe(true);
	await page.goto('/settings?tab=general');
	await page.getByRole('checkbox', { name: /enable.*(?:local|offline).*financial.*data/i }).check();
	await expect(page.getByRole('status')).toContainText(/offline data enabled/i);

	let release!: () => void;
	let entered!: () => void;
	const held = new Promise<void>((resolve) => (release = resolve));
	const intercepted = new Promise<void>((resolve) => (entered = resolve));
	await page.route('**/api/me', async (route) => {
		entered();
		await held;
		await route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(await profileResponse.json()) }).catch(() => {});
	});
	await page.reload();
	await intercepted;
	if (info.project.name === 'mobile') await page.getByRole('button', { name: /open menu/i }).click();
	await page.getByRole('button', { name: /sign out/i }).click();
	await expect(page).toHaveURL(/\/login/);
	release();

	const retained = await page.evaluate(
		(userId) =>
			new Promise<boolean>((resolve, reject) => {
				const request = indexedDB.open('coincraft-offline');
				request.onerror = () => reject(request.error);
				request.onsuccess = () => {
					const db = request.result;
					const tx = db.transaction(['identity', 'profiles', 'snapshots'], 'readonly');
					const identity = tx.objectStore('identity').get('active');
					const profile = tx.objectStore('profiles').get(userId);
					const snapshots = tx.objectStore('snapshots').index('userId').count(IDBKeyRange.only(userId));
					tx.oncomplete = () => {
						db.close();
						resolve(identity.result?.userId === userId || profile.result !== undefined || snapshots.result !== 0);
					};
					tx.onerror = () => reject(tx.error);
				};
			}),
		profile.id
	);
	expect(retained).toBe(false);
	await expect(page.getByText('Held profile private record')).toHaveCount(0);
});

test('opt_out_in_one_tab_clears_cached_rows_from_other_tabs', async ({ page }, info) => {
	const baseURL = info.project.use.baseURL!;
	const origin = new URL(baseURL).origin;
	await makeUser(page, uniq(`e2e-offline-cross-tab-${info.project.name}@example.test`));
	const profileResponse = await page.request.get('/api/me');
	expect(profileResponse.ok()).toBe(true);
	const userId = ((await profileResponse.json()) as { id: string }).id;
	const accountResponse = await page.request.post(
		'/api/accounts',
		{ data: { name: 'Cross-tab offline account', currency: 'CRC', type: 'bank', initial_balance: '0' }, headers: { origin } }
	);
	expect(accountResponse.ok(), await accountResponse.text()).toBe(true);
	const account = (await accountResponse.json()) as { id: string };
	const categoryResponse = await page.request.post(
		'/api/categories',
		{ data: { name: 'Cross-tab offline category', kind: 'expense' }, headers: { origin } }
	);
	expect(categoryResponse.ok(), await categoryResponse.text()).toBe(true);
	const category = (await categoryResponse.json()) as { id: string };
	const entryResponse = await page.request.post(
		'/api/entries',
		{
			data: { kind: 'expense', amount: '2.5000', account_id: account.id, category_id: category.id, occurred_at: crAt('12:00'), description: 'Cross-tab private row', idempotency_key: crypto.randomUUID() },
			headers: { origin }
		}
	);
	expect(entryResponse.ok(), await entryResponse.text()).toBe(true);

	await page.goto('/settings?tab=general');
	const enable = page.getByRole('checkbox', { name: /enable.*(?:local|offline).*financial.*data/i });
	await expect(enable).toBeVisible();
	await enable.check();
	await expect(page.getByRole('status')).toContainText(/offline data enabled/i);
	await expect
		.poll(
			() =>
				page.evaluate(
					(description) =>
						new Promise<boolean>((resolve) => {
							const request = indexedDB.open('coincraft-offline');
							request.onerror = () => resolve(false);
							request.onsuccess = () => {
								const db = request.result;
								const tx = db.transaction('snapshots', 'readonly');
								const rows = tx.objectStore('snapshots').getAll();
								tx.oncomplete = () => {
									db.close();
									resolve((rows.result as { entries: { description: string }[] }[]).some((snapshot) => snapshot.entries.some((entry) => entry.description === description)));
								};
							};
						}),
					'Cross-tab private row'
				),
			{ timeout: 20_000 }
		)
		.toBe(true);

	const other = await page.context().newPage();
	await other.goto('/expenses');
	await expect(other.getByText('Cross-tab private row')).toBeVisible();
	await other.route('**/api/**', (route) => route.abort('internetdisconnected'));
	await enable.uncheck();
	await expect(other.getByText('Cross-tab private row')).toHaveCount(0);
	const cleared = await page.evaluate(
		(id) =>
			new Promise<{ profile: unknown; enabled: boolean; snapshots: number }>((resolve, reject) => {
				const request = indexedDB.open('coincraft-offline');
				request.onerror = () => reject(request.error);
				request.onsuccess = () => {
					const db = request.result;
					const tx = db.transaction(['profiles', 'preferences', 'snapshots'], 'readonly');
					const profile = tx.objectStore('profiles').get(id);
					const preference = tx.objectStore('preferences').get(id);
					const snapshots = tx.objectStore('snapshots').index('userId').count(IDBKeyRange.only(id));
					tx.oncomplete = () => {
						resolve({ profile: profile.result, enabled: preference.result?.enabled === true, snapshots: snapshots.result });
						db.close();
					};
					tx.onerror = () => reject(tx.error);
				};
			}),
		userId
	);
	expect(cleared.profile).toBeUndefined();
	expect(cleared.enabled).toBe(false);
	expect(cleared.snapshots).toBe(0);
	await other.close();
});
