import { expect, test, type Page } from '@playwright/test';
import { blockOfflineApi, crAt, installOfflineApiGateForPage, makeUser, signIn } from './helpers';

test.use({ serviceWorkers: 'allow' });

const unique = () => `e2e-pwa-${test.info().project.name}-${Date.now() % 1e6}@example.test`;
type FetchGateState = {
	apiUnavailable: boolean;
	profileRequests: number;
	failProfileAt: number | null;
	holdProfileAt: number | null;
	profileHeld: boolean;
	releaseProfile: () => void;
	summaryRequests: number;
	failSummaryAt: number | null;
	summaryFailures: number;
	entriesHeld: number;
	holdEntries: boolean;
	releaseEntries: () => void;
	referenceRequests: number;
	referencesHeld: number;
	holdReferences: boolean;
	releaseReferences: () => void;
};
type FetchGateConfig = Partial<Pick<FetchGateState, 'apiUnavailable' | 'profileRequests' | 'failProfileAt' | 'holdProfileAt' | 'summaryRequests' | 'failSummaryAt' | 'entriesHeld' | 'holdEntries' | 'referenceRequests' | 'referencesHeld' | 'holdReferences'>>;

declare global {
	interface Window {
		__pwaFetchGate: FetchGateState;
		setTestVisibility: (state: DocumentVisibilityState) => void;
	}
}

// Fetch gates also work when a service worker controls the page (WebKit page.route does not).
async function installFetchGate(page: Page) {
	await page.addInitScript(() => {
		const state: FetchGateState = {
			apiUnavailable: false,
			profileRequests: 0,
			failProfileAt: null,
			holdProfileAt: null,
			profileHeld: false,
			releaseProfile: () => {},
			summaryRequests: 0,
			failSummaryAt: null,
			summaryFailures: 0,
			entriesHeld: 0,
			holdEntries: false,
			releaseEntries: () => {},
			referenceRequests: 0,
			referencesHeld: 0,
			holdReferences: false,
			releaseReferences: () => {}
		};
		let releaseProfile: (() => void) | undefined;
		const entryReleases: (() => void)[] = [];
		const referenceReleases: (() => void)[] = [];
		state.releaseProfile = () => {
			releaseProfile?.();
			releaseProfile = undefined;
		};
		state.releaseReferences = () => {
			state.holdReferences = false; // a later refresh supersedes the held one and must not hang
			for (const release of referenceReleases.splice(0)) release();
		};
		state.releaseEntries = () => {
			for (const release of entryReleases.splice(0)) release();
		};
		Object.defineProperty(window, '__pwaFetchGate', { value: state });
		const nativeFetch = window.fetch.bind(window);
		window.fetch = async (input, init) => {
			const path = new URL(input instanceof Request ? input.url : String(input), location.href).pathname;
			if (path.startsWith('/api/') && state.apiUnavailable) throw new TypeError('Failed to fetch');
			if (path === '/api/me') {
				state.profileRequests++;
				if (state.profileRequests === state.failProfileAt) {
					return new Response(JSON.stringify({ code: 'internal', message: 'Temporary outage' }), {
						status: 503,
						headers: { 'Content-Type': 'application/json' }
					});
				}
				if (state.profileRequests === state.holdProfileAt) {
					state.profileHeld = true;
					await new Promise<void>((resolve) => (releaseProfile = resolve));
				}
			}
			if (path === '/api/summary') {
				state.summaryRequests++;
				if (state.summaryRequests === state.failSummaryAt) {
					state.summaryFailures++;
					return new Response(JSON.stringify({ code: 'internal', message: 'Temporary outage' }), {
						status: 503,
						headers: { 'Content-Type': 'application/json' }
					});
				}
			}
			if (path === '/api/entries' && state.holdEntries) {
				state.entriesHeld++;
				await new Promise<void>((resolve) => entryReleases.push(resolve));
			}
			if (path === '/api/accounts' || path === '/api/categories') {
				state.referenceRequests++;
				if (state.holdReferences) {
					state.referencesHeld++;
					await new Promise<void>((resolve) => referenceReleases.push(resolve));
				}
			}
			return nativeFetch(input, init);
		};
	});
}

async function configureFetchGate(page: Page, config: FetchGateConfig) {
	await page.evaluate((next) => Object.assign((window as Window & { __pwaFetchGate: FetchGateState }).__pwaFetchGate, next), config);
}

test('manifest_valid', async ({ page }) => {
	const response = await page.request.get('/manifest.webmanifest');
	expect(response.ok()).toBe(true);
	const manifest = await response.json();
	expect(manifest).toMatchObject({
		name: 'CoinCraft',
		short_name: 'CoinCraft',
		start_url: '/',
		display: 'standalone',
		background_color: '#0e1014',
		theme_color: '#0e1014'
	});
	expect(manifest.icons).toEqual(expect.arrayContaining([
		{ src: '/icons/icon-192.png', sizes: '192x192', type: 'image/png' },
		{ src: '/icons/icon-512.png', sizes: '512x512', type: 'image/png' },
		{ src: '/icons/icon-maskable-512.png', sizes: '512x512', type: 'image/png', purpose: 'maskable' }
	]));
	await page.goto('/login');
	for (const icon of manifest.icons) {
		const iconResponse = await page.request.get(icon.src);
		expect(iconResponse.status()).toBe(200);
		expect(iconResponse.headers()['content-type']).toContain('image/png');
		const hasCoinCraftArtwork = await page.evaluate(async (src) => {
			const image = new Image();
			image.src = src;
			await image.decode();
			const canvas = document.createElement('canvas');
			canvas.width = image.width;
			canvas.height = image.height;
			const context = canvas.getContext('2d')!;
			context.drawImage(image, 0, 0);
			const pixels = context.getImageData(0, 0, image.width, image.height).data;
			let hasMark = false;
			let hasBackground = false;
			for (let index = 0; index < pixels.length; index += 4) {
				const [red, green, blue, alpha] = pixels.slice(index, index + 4);
				hasMark ||= alpha > 200 && Math.abs(red - 197) < 24 && Math.abs(green - 139) < 24 && Math.abs(blue - 24) < 24;
				hasBackground ||= alpha > 200 && red < 24 && green < 24 && blue < 28;
			}
			return hasMark && hasBackground;
		}, icon.src);
		expect(hasCoinCraftArtwork).toBe(true);
	}
});

test('sw_registered', async ({ page }) => {
	await page.goto('/login');
	const scope = await page.evaluate(async () => (await navigator.serviceWorker.ready).scope);
	expect(new URL(scope).pathname).toBe('/');
});

test('api_not_cached', async ({ page }) => {
	await signIn(page);
	await page.goto('/');
	await page.evaluate(() => navigator.serviceWorker.ready);
	await expect.poll(() => page.evaluate(() => !!navigator.serviceWorker.controller)).toBe(true);
	// The worker must leave /api alone: the request goes straight to the network, never through respondWith.
	const [fresh] = await Promise.all([page.waitForResponse((r) => new URL(r.url()).pathname === '/api/me'), page.evaluate(() => fetch('/api/me'))]);
	expect(fresh.fromServiceWorker()).toBe(false);
});

test('visible API outage recovers summary and new ledger row without navigator events or navigation', async ({ page }, info) => {
	await installFetchGate(page);
	await page.addInitScript(() => {
		Object.defineProperty(navigator, 'onLine', { configurable: true, get: () => true });
		const add = EventTarget.prototype.addEventListener;
		EventTarget.prototype.addEventListener = function (type, listener, options) {
			if (this === window && (type === 'online' || type === 'offline')) return;
			return add.call(this, type, listener, options);
		};
	});
	const user = await makeUser(page, unique());
	const origin = new URL(info.project.use.baseURL!).origin;
	const accountResponse = await page.request.post('/api/accounts', {
		data: { name: 'PWA API recovery', currency: 'CRC', type: 'bank', initial_balance: '0' },
		headers: { origin }
	});
	expect(accountResponse.ok(), await accountResponse.text()).toBe(true);
	const account = (await accountResponse.json()) as { id: string };
	const categoryResponse = await page.request.post('/api/categories', {
		data: { name: 'PWA API recovery expense', kind: 'expense' },
		headers: { origin }
	});
	expect(categoryResponse.ok(), await categoryResponse.text()).toBe(true);
	const category = (await categoryResponse.json()) as { id: string };

	await page.goto('/');
	const headline = page.getByTestId('headline');
	await expect(headline).toHaveText('₡0.00 available');
	await expect(page.getByRole('button', { name: 'Connection status: Online' })).toBeVisible();
	await page.evaluate(() => navigator.serviceWorker.ready);
	await expect.poll(() => page.evaluate(() => !!navigator.serviceWorker.controller)).toBe(true);
	const originalUrl = page.url();

	try {
		await configureFetchGate(page, { apiUnavailable: true });
		const outageStartedAt = Date.now();
		await expect(page.getByRole('button', { name: 'Connection status: Offline' })).toBeVisible({ timeout: 15_000 });
		expect(Date.now() - outageStartedAt).toBeLessThanOrEqual(15_000);
		expect(page.url()).toBe(originalUrl);
		expect(await page.evaluate(() => document.visibilityState)).toBe('visible');
		expect(await page.evaluate(() => navigator.onLine)).toBe(true);

		const entryResponse = await page.request.post('/api/entries', {
			data: {
				kind: 'expense',
				amount: '100',
				account_id: account.id,
				category_id: category.id,
				occurred_at: crAt('00:10'),
				description: 'PWA API recovery expense',
				idempotency_key: crypto.randomUUID()
			},
			headers: { origin }
		});
		expect(entryResponse.ok(), await entryResponse.text()).toBe(true);
		await configureFetchGate(page, { apiUnavailable: false });

		await expect(page.getByRole('button', { name: 'Connection status: Online' })).toBeVisible({ timeout: 15_000 });
		await expect(headline).toHaveText('₡100.00 over', { timeout: 15_000 });
		await expect(page.getByRole('button', { name: /PWA API recovery expense/ })).toBeVisible();
		expect(page.url()).toBe(originalUrl);
		expect(await page.evaluate(() => navigator.onLine)).toBe(true);
	} finally {
		await configureFetchGate(page, { apiUnavailable: false });
	}
});

test('API-proven recovery refreshes content even while navigator reports offline', async ({ page }, info) => {
	await installFetchGate(page);
	await page.addInitScript(() => {
		Object.defineProperty(navigator, 'onLine', { configurable: true, get: () => false });
		const add = EventTarget.prototype.addEventListener;
		EventTarget.prototype.addEventListener = function (type, listener, options) {
			if (this === window && (type === 'online' || type === 'offline')) return;
			return add.call(this, type, listener, options);
		};
	});
	const user = await makeUser(page, unique());
	const origin = new URL(info.project.use.baseURL!).origin;
	const accountResponse = await page.request.post('/api/accounts', {
		data: { name: 'PWA navigator offline', currency: 'CRC', type: 'bank', initial_balance: '0' },
		headers: { origin }
	});
	expect(accountResponse.ok(), await accountResponse.text()).toBe(true);
	const account = (await accountResponse.json()) as { id: string };
	const categoryResponse = await page.request.post('/api/categories', {
		data: { name: 'PWA navigator offline expense', kind: 'expense' },
		headers: { origin }
	});
	expect(categoryResponse.ok(), await categoryResponse.text()).toBe(true);
	const category = (await categoryResponse.json()) as { id: string };

	await page.goto('/');
	const headline = page.getByTestId('headline');
	await expect(headline).toHaveText('₡0.00 available');
	await expect(page.getByRole('button', { name: 'Connection status: Online' })).toBeVisible();
	await page.evaluate(() => navigator.serviceWorker.ready);
	await expect.poll(() => page.evaluate(() => !!navigator.serviceWorker.controller)).toBe(true);
	expect(await page.evaluate(() => navigator.onLine)).toBe(false);
	const originalUrl = page.url();

	try {
		await configureFetchGate(page, { apiUnavailable: true });
		await expect(page.getByRole('button', { name: 'Connection status: Offline' })).toBeVisible({ timeout: 15_000 });
		expect(page.url()).toBe(originalUrl);

		const entryResponse = await page.request.post('/api/entries', {
			data: {
				kind: 'expense',
				amount: '100',
				account_id: account.id,
				category_id: category.id,
				occurred_at: crAt('00:10'),
				description: 'PWA navigator offline expense',
				idempotency_key: crypto.randomUUID()
			},
			headers: { origin }
		});
		expect(entryResponse.ok(), await entryResponse.text()).toBe(true);
		await configureFetchGate(page, { apiUnavailable: false });

		await expect(page.getByRole('button', { name: 'Connection status: Online' })).toBeVisible({ timeout: 15_000 });
		await expect(headline).toHaveText('₡100.00 over', { timeout: 15_000 });
		await expect(page.getByRole('button', { name: /PWA navigator offline expense/ })).toBeVisible();
		expect(page.url()).toBe(originalUrl);
		expect(await page.evaluate(() => navigator.onLine)).toBe(false);
	} finally {
		await configureFetchGate(page, { apiUnavailable: false });
	}
});

test('offline_shell', async ({ page, context, browserName }) => {
	await page.addInitScript(
		(suppressAppOnline) => {
			const nativeAdd = EventTarget.prototype.addEventListener;
			nativeAdd.call(window, 'online', () => {
				sessionStorage.setItem('pwa.onlineEvents', String(Number(sessionStorage.getItem('pwa.onlineEvents') || 0) + 1));
			});
			if (suppressAppOnline) {
				EventTarget.prototype.addEventListener = function (type, listener, options) {
					if (this === window && type === 'online') return;
					return nativeAdd.call(this, type, listener, options);
				};
			}
		},
		browserName === 'chromium'
	);
	await makeUser(page, unique());
	await page.goto('/');
	await expect(page.getByTestId('headline')).toBeVisible();
	await page.evaluate(() => navigator.serviceWorker.ready);
	await expect.poll(() => page.evaluate(() => !!navigator.serviceWorker.controller)).toBe(true);
	await context.setOffline(true);
	await expect.poll(() => page.evaluate(() => navigator.onLine)).toBe(false);
	await page.reload();
	await expect(page.getByText('Offline — live data is unavailable')).toBeVisible();
	await expect(page.getByText(/This site can’t be reached|Unable to connect/i)).toHaveCount(0);
	await page.evaluate(() => sessionStorage.setItem('pwa.onlineEvents', '0'));
	await context.setOffline(false);
	await expect.poll(() => page.evaluate(() => navigator.onLine)).toBe(true);
	if (browserName === 'firefox') await expect.poll(() => page.evaluate(() => Number(sessionStorage.getItem('pwa.onlineEvents')))).toBe(0);
	if (browserName === 'chromium') await expect.poll(() => page.evaluate(() => Number(sessionStorage.getItem('pwa.onlineEvents')))).toBe(1);
	await expect(page.getByText('Offline — live data is unavailable')).toHaveCount(0);
});

test('prepared_shell_navigation_offline_reports_unavailable_live_data', async ({ page, context }) => {
	await installOfflineApiGateForPage(page);
	await makeUser(page, unique());
	await page.goto('/expenses');
	await expect(page.getByRole('heading', { name: 'Expenses' })).toBeVisible();
	await page.evaluate(() => navigator.serviceWorker.ready);
	await expect.poll(() => page.evaluate(() => !!navigator.serviceWorker.controller)).toBe(true);

	await context.setOffline(true);
	await expect.poll(() => page.evaluate(() => navigator.onLine)).toBe(false);
	// Firefox can still reach the loopback API after reporting offline.
	await blockOfflineApi(page);
	await page.goto('/incomes');
	await expect(page.getByRole('heading', { name: 'Incomes' })).toBeVisible();
	await expect(page.getByText('Offline — live data is unavailable')).toBeVisible();
	await expect(page.getByRole('alert')).toBeVisible();
	await expect(page.getByText(/last loaded page|cached financial data|last sync/i)).toHaveCount(0);
});

test('foreground_recovery_keeps_successful_summary_without_duplicate_fetch', async ({ page }, info) => {
	await installFetchGate(page);
	await page.addInitScript(() => {
		let visibility: DocumentVisibilityState = 'visible';
		Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => visibility });
		Object.defineProperty(window, 'setTestVisibility', {
			value: (next: DocumentVisibilityState) => {
				visibility = next;
				document.dispatchEvent(new Event('visibilitychange'));
			}
		});
	});
	await makeUser(page, unique());
	const origin = new URL(info.project.use.baseURL!).origin;
	const post = async (path: string, data: object) => {
		const response = await page.request.post(path, { data, headers: { origin } });
		expect(response.ok(), await response.text()).toBe(true);
		return response.json();
	};
	const account = (await post('/api/accounts', { name: 'PWA summary recovery', currency: 'CRC', type: 'bank', initial_balance: '0' })) as { id: string };
	const category = (await post('/api/categories', { name: 'PWA summary recovery', kind: 'expense' })) as { id: string };
	await page.goto('/');
	const headline = page.getByTestId('headline');
	await expect(headline).toHaveText('₡0.00 available');
	await configureFetchGate(page, { profileRequests: 0, holdProfileAt: 1, summaryRequests: 0, failSummaryAt: 2, holdEntries: true });

	await page.evaluate(() => (window as Window & { setTestVisibility: (state: DocumentVisibilityState) => void }).setTestVisibility('hidden'));
	await post('/api/entries', {
		kind: 'expense',
		amount: '100',
		account_id: account.id,
		category_id: category.id,
		occurred_at: crAt('00:10'),
		description: 'PWA summary recovery expense',
		idempotency_key: crypto.randomUUID()
	});

	const recoveredProfile = page.waitForResponse((response) => new URL(response.url()).pathname === '/api/me' && response.ok());
	try {
		await page.evaluate(() => (window as Window & { setTestVisibility: (state: DocumentVisibilityState) => void }).setTestVisibility('visible'));
		await expect.poll(() => page.evaluate(() => (window as Window & { __pwaFetchGate: FetchGateState }).__pwaFetchGate.profileHeld)).toBe(true);
		await page.evaluate(() => (window as Window & { __pwaFetchGate: FetchGateState }).__pwaFetchGate.releaseProfile());
		await recoveredProfile;
		await expect.poll(() => page.evaluate(() => (window as Window & { __pwaFetchGate: FetchGateState }).__pwaFetchGate.entriesHeld)).toBeGreaterThan(0);
		expect(await page.evaluate(() => {
			const gate = (window as Window & { __pwaFetchGate: FetchGateState }).__pwaFetchGate;
			return { requests: gate.summaryRequests, failures: gate.summaryFailures };
		})).toEqual({ requests: 1, failures: 0 });
		await expect(headline).toHaveText('₡100.00 over');
	} finally {
		await page.evaluate(() => {
			const gate = (window as Window & { __pwaFetchGate: FetchGateState }).__pwaFetchGate;
			gate.releaseProfile();
			gate.releaseEntries();
		});
	}
	await expect(page.getByRole('button', { name: /PWA summary recovery expense/ })).toBeVisible();
});

test('foreground_refreshes_after_connectivity_changes_while_hidden', async ({ page, context }, info) => {
	await page.addInitScript(() => {
		let visibility: DocumentVisibilityState = 'visible';
		Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => visibility });
		Object.defineProperty(window, 'setTestVisibility', {
			value: (next: DocumentVisibilityState) => {
				visibility = next;
				document.dispatchEvent(new Event('visibilitychange'));
			}
		});
		const add = EventTarget.prototype.addEventListener;
		EventTarget.prototype.addEventListener = function (type, listener, options) {
			if (this === window && (type === 'online' || type === 'offline')) return;
			return add.call(this, type, listener, options);
		};
	});
	await makeUser(page, unique());
	const origin = new URL(info.project.use.baseURL!).origin;
	const post = async (path: string, data: object) => {
		const response = await page.request.post(path, { data, headers: { origin } });
		expect(response.ok(), await response.text()).toBe(true);
		return response.json();
	};
	const account = (await post('/api/accounts', { name: 'PWA foreground', currency: 'CRC', type: 'bank', initial_balance: '0' })) as { id: string };
	const category = (await post('/api/categories', { name: 'PWA foreground expense', kind: 'expense' })) as { id: string };
	await page.goto('/');
	const headline = page.getByTestId('headline');
	await expect(headline).toHaveText('₡0.00 available');
	await page.evaluate(() => (window as Window & { setTestVisibility: (state: DocumentVisibilityState) => void }).setTestVisibility('hidden'));
	await context.setOffline(true);
	await expect.poll(() => page.evaluate(() => navigator.onLine)).toBe(false);
	await post('/api/entries', {
		kind: 'expense',
		amount: '100',
		account_id: account.id,
		category_id: category.id,
		occurred_at: crAt('00:10'),
		description: 'PWA foreground expense',
		idempotency_key: crypto.randomUUID()
	});
	await context.setOffline(false);
	await expect.poll(() => page.evaluate(() => navigator.onLine)).toBe(true);
	await page.evaluate(() => (window as Window & { setTestVisibility: (state: DocumentVisibilityState) => void }).setTestVisibility('visible'));

	await expect(headline).toHaveText('₡100.00 over');
	await expect(page.getByRole('button', { name: /PWA foreground expense/ })).toBeVisible();
});

test('offline_reload_reconnect_restores_summary_and_list', async ({ page, context }, info) => {
	await makeUser(page, unique());
	const origin = new URL(info.project.use.baseURL!).origin;
	const post = async (path: string, data: object) => {
		const response = await page.request.post(path, { data, headers: { origin } });
		expect(response.ok(), await response.text()).toBe(true);
		return response.json();
	};
	const account = (await post('/api/accounts', { name: 'PWA reconnect', currency: 'CRC', type: 'bank', initial_balance: '0' })) as { id: string };
	const income = (await post('/api/categories', { name: 'PWA income', kind: 'income' })) as { id: string };
	const expense = (await post('/api/categories', { name: 'PWA expense', kind: 'expense' })) as { id: string };
	const occurredAt = crAt('00:10');
	for (const entry of [
		{ kind: 'income', amount: '5000', category_id: income.id },
		{ kind: 'expense', amount: '1000', category_id: expense.id, description: 'PWA reconnect expense' }
	]) {
		await post('/api/entries', { ...entry, account_id: account.id, occurred_at: occurredAt, idempotency_key: crypto.randomUUID() });
	}

	await page.goto('/');
	const headline = page.getByTestId('headline');
	await expect(headline).toHaveText('₡4,000.00 available');
	const period = await page.getByTestId('resumen-period').innerText();
	const entry = page.getByRole('button', { name: /PWA expense.*PWA reconnect expense/ });
	await expect(entry).toBeVisible();
	await page.evaluate(() => navigator.serviceWorker.ready);
	await expect.poll(() => page.evaluate(() => !!navigator.serviceWorker.controller)).toBe(true);

	// Reconnect must bootstrap the period instead of relying on local period storage.
	await page.evaluate(() => localStorage.removeItem('pw.period'));
	await context.setOffline(true);
	await page.reload();
	await expect(page.getByText('Offline — live data is unavailable')).toBeVisible();
	await expect(page.getByRole('heading', { name: 'Overview' })).toBeVisible();
	await expect.poll(() => page.evaluate(() => navigator.onLine)).toBe(false);
	await context.setOffline(false);

	await expect(page.getByText('Offline — live data is unavailable')).toHaveCount(0);
	await expect(headline).toHaveText('₡4,000.00 available');
	await expect(page.getByTestId('resumen-period')).toHaveText(period);
	await expect(entry).toBeVisible();
});

test('reconnect_refresh_survives_concurrent_visibility_profile_request', async ({ page, context }, info) => {
	await installFetchGate(page);
	await makeUser(page, unique());
	const origin = new URL(info.project.use.baseURL!).origin;
	const post = async (path: string, data: object) => {
		const response = await page.request.post(path, { data, headers: { origin } });
		expect(response.ok(), await response.text()).toBe(true);
		return response.json();
	};
	const account = (await post('/api/accounts', { name: 'PWA race', currency: 'CRC', type: 'bank', initial_balance: '0' })) as { id: string };
	const category = (await post('/api/categories', { name: 'PWA race expense', kind: 'expense' })) as { id: string };
	await post('/api/entries', { kind: 'expense', amount: '100', account_id: account.id, category_id: category.id, occurred_at: crAt('00:10'), description: 'PWA race entry', idempotency_key: crypto.randomUUID() });
	await page.goto('/');
	await expect(page.getByTestId('headline')).toBeVisible();
	const entry = page.getByRole('button', { name: /PWA race entry/ });
	await expect(entry).toBeVisible();
	await page.evaluate(() => navigator.serviceWorker.ready);
	await expect.poll(() => page.evaluate(() => !!navigator.serviceWorker.controller)).toBe(true);

	await context.setOffline(true);
	await page.reload();
	await expect(page.getByText('Offline — live data is unavailable')).toBeVisible();
	await configureFetchGate(page, { profileRequests: 0, holdProfileAt: 1 });

	try {
		await context.setOffline(false);
		await expect.poll(() => page.evaluate(() => (window as Window & { __pwaFetchGate: FetchGateState }).__pwaFetchGate.profileHeld)).toBe(true);
		await page.evaluate(() => document.dispatchEvent(new Event('visibilitychange')));
	} finally {
		await page.evaluate(() => (window as Window & { __pwaFetchGate: FetchGateState }).__pwaFetchGate.releaseProfile());
	}

	await expect(page.getByTestId('headline')).toHaveText('₡100.00 over');
	await expect(entry).toBeVisible();
	await expect(page.getByText('Offline — live data is unavailable')).toHaveCount(0);
});

test('reconnect_retries_transient_profile_failure_once_online', async ({ page, context }) => {
	await installFetchGate(page);
	await makeUser(page, unique());
	await page.goto('/');
	await expect(page.getByTestId('headline')).toBeVisible();
	await page.evaluate(() => navigator.serviceWorker.ready);
	await expect.poll(() => page.evaluate(() => !!navigator.serviceWorker.controller)).toBe(true);
	await page.evaluate(() => localStorage.removeItem('pw.period'));

	await context.setOffline(true);
	await page.reload();
	await expect(page.getByText('Offline — live data is unavailable')).toBeVisible();
	await configureFetchGate(page, { profileRequests: 0, failProfileAt: 1, holdProfileAt: 2 });

	const recoveredProfile = page.waitForResponse((response) => new URL(response.url()).pathname === '/api/me' && response.ok());
	try {
		await context.setOffline(false);
		await expect.poll(() => page.evaluate(() => (window as Window & { __pwaFetchGate: FetchGateState }).__pwaFetchGate.profileHeld)).toBe(true);
		await page.evaluate(() => (window as Window & { __pwaFetchGate: FetchGateState }).__pwaFetchGate.releaseProfile());
		await recoveredProfile;
		await expect(page.getByTestId('headline')).toHaveText('₡0.00 available');
		await expect(page.getByText('Offline — live data is unavailable')).toHaveCount(0);
		expect(await page.evaluate(() => (window as Window & { __pwaFetchGate: FetchGateState }).__pwaFetchGate.profileRequests)).toBe(2);
	} finally {
		await page.evaluate(() => (window as Window & { __pwaFetchGate: FetchGateState }).__pwaFetchGate.releaseProfile());
	}
});

test('reconnect_reloads_reference_data_after_offline_entry_page_reload', async ({ page, context }, info) => {
	await installFetchGate(page);
	await makeUser(page, unique());
	const origin = new URL(info.project.use.baseURL!).origin;
	const post = async (path: string, data: object) => {
		const response = await page.request.post(path, { data, headers: { origin } });
		expect(response.ok(), await response.text()).toBe(true);
		return response.json();
	};
	const from = (await post('/api/accounts', { name: 'PWA From', currency: 'CRC', type: 'bank', initial_balance: '0' })) as { id: string };
	const to = (await post('/api/accounts', { name: 'PWA To', currency: 'CRC', type: 'bank', initial_balance: '0' })) as { id: string };
	await post('/api/transfers', { from_account: from.id, to_account: to.id, amount: '700', occurred_at: crAt('00:10'), description: 'PWA transfer', idempotency_key: crypto.randomUUID() });

	await page.goto('/expenses');
	await expect(page.getByRole('button', { name: /PWA From ⇄ PWA To/ })).toBeVisible();
	await page.evaluate(() => navigator.serviceWorker.ready);
	await expect.poll(() => page.evaluate(() => !!navigator.serviceWorker.controller)).toBe(true);

	await context.setOffline(true);
	await page.reload();
	await expect(page.getByText('Offline — live data is unavailable')).toBeVisible();
	await expect(page.getByRole('heading', { name: 'Expenses' })).toBeVisible();

	await configureFetchGate(page, { referenceRequests: 0, referencesHeld: 0, holdReferences: true });

	const entriesRefresh = page.waitForResponse((response) => new URL(response.url()).pathname === '/api/entries' && response.ok());
	try {
		await context.setOffline(false);
		await expect.poll(() => page.evaluate(() => (window as Window & { __pwaFetchGate: FetchGateState }).__pwaFetchGate.referencesHeld)).toBeGreaterThanOrEqual(2);
		await entriesRefresh;
	} finally {
		await page.evaluate(() => (window as Window & { __pwaFetchGate: FetchGateState }).__pwaFetchGate.releaseReferences());
	}

	await expect(page.getByRole('button', { name: /PWA From ⇄ PWA To/ })).toBeVisible();
	await expect(page.getByRole('alert')).toHaveCount(0);
});
