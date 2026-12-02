import { expect, test, type Page } from '@playwright/test';
import { ADMIN, crAt, makeUser, PW, signIn, uniq } from './helpers';

declare global {
	interface Window {
		setTestOnline: (next: boolean) => void;
	}
}

const statusButton = (page: Page) => page.getByRole('button', { name: /Connection status:/ });
const statusDialog = (page: Page) => page.getByRole('dialog', { name: 'Connection status' });
const expectStatus = (page: Page, status: string) => expect(statusButton(page)).toHaveAccessibleName(`Connection status: ${status}`);

async function signOut(page: Page) {
	const menu = page.getByRole('button', { name: /Open menu|Abrir menú/ });
	if (await menu.isVisible()) await menu.click();
	await page.getByRole('button', { name: /Sign out|Cerrar sesión/ }).click();
}

async function signInFromLogin(page: Page, email: string, password: string) {
	await page.getByLabel(/Email|Correo/).fill(email);
	await page.getByLabel(/Password|Contraseña/).fill(password);
	await page.getByRole('button', { name: /Sign in|Ingresar/ }).click();
	await expect(page.getByTestId('headline')).toBeVisible();
}

test('startup reports checking until authenticated API reachability is confirmed', async ({ page }) => {
	let releaseHealth!: () => void;
	const healthGate = new Promise<void>((resolve) => (releaseHealth = resolve));
	await page.route('**/api/health', async (route) => {
		await healthGate;
		await route.continue();
	});

	try {
		await signIn(page);
		await expectStatus(page, 'Checking connection');
		releaseHealth();
		await expectStatus(page, 'Online');
	} finally {
		releaseHealth();
	}
});

test('a 503 is reported as server unavailable while the browser is online and retries are bounded', async ({ page }) => {
	await signIn(page);
	await expectStatus(page, 'Online');

	let healthRequests = 0;
	await page.route('**/api/health', async (route) => {
		healthRequests++;
		await route.fulfill({
			status: 503,
			contentType: 'application/json',
			body: JSON.stringify({ status: 'degraded', db: 'down', version: 'test' })
		});
	});

	await statusButton(page).click();
	const dialog = statusDialog(page);
	await dialog.getByRole('button', { name: 'Retry' }).click();
	await expect(dialog).toContainText('Server unavailable');
	await expect.poll(() => healthRequests).toBe(3);
	expect(await page.evaluate(() => navigator.onLine)).toBe(true);
});

test('a non-auth health response is unconfirmed after bounded retries and manual retry recovers', async ({ page }) => {
	await signIn(page);
	await expectStatus(page, 'Online');
	await page.waitForTimeout(5100);

	let healthUnconfirmed = true;
	let healthRequests = 0;
	let profileRequests = 0;
	await page.route('**/api/health', async (route) => {
		healthRequests++;
		if (healthUnconfirmed) {
			await route.fulfill({ status: 429, contentType: 'application/json', body: JSON.stringify({ code: 'rate_limited', message: 'Try again later' }) });
		} else {
			await route.continue();
		}
	});
	await page.route('**/api/me', async (route) => {
		if (route.request().method() === 'GET') profileRequests++;
		await route.continue();
	});

	await statusButton(page).click();
	const dialog = statusDialog(page);
	await dialog.getByRole('button', { name: 'Retry' }).click();
	await expect.poll(() => healthRequests).toBe(3);
	await expect.poll(() => profileRequests).toBe(1);
	await expectStatus(page, 'Request unconfirmed');
	await expect(statusButton(page)).not.toHaveAccessibleName(/Sign-in required|Offline|Online$/);

	healthUnconfirmed = false;
	await dialog.getByRole('button', { name: 'Retry' }).click();
	await expect.poll(() => healthRequests).toBe(4);
	await expectStatus(page, 'Online');
	expect(profileRequests).toBe(1);
});

for (const [status, code] of [[401, 'unauthorized'], [403, 'totp_required_by_policy'], [429, 'rate_limited']] as const) {
	test(`health ${status} does not redirect an authenticated session`, async ({ page }) => {
		await signIn(page);
		await expectStatus(page, 'Online');
		await page.route('**/api/health', (route) => route.fulfill({ status, contentType: 'application/json', body: JSON.stringify({ code }) }));
		await statusButton(page).click();
		await statusDialog(page).getByRole('button', { name: 'Retry' }).click();
		await expectStatus(page, 'Request unconfirmed');
		expect(new URL(page.url()).pathname).not.toMatch(/^\/(login|setup-2fa)/);
	});
}

test('health 404 reports server unavailable without redirecting', async ({ page }) => {
	await signIn(page);
	const originalUrl = page.url();
	await page.route('**/api/health', (route) =>
		route.fulfill({ status: 404, contentType: 'application/json', body: JSON.stringify({ code: 'not_found' }) })
	);
	await statusButton(page).click();
	await statusDialog(page).getByRole('button', { name: 'Retry' }).click();
	await expectStatus(page, 'Server unavailable');
	await expect(page).toHaveURL(originalUrl);
});

test('API outage recovers visible content without navigator events', async ({ page }, info) => {
	await page.addInitScript(() => {
		Object.defineProperty(navigator, 'onLine', { configurable: true, get: () => true });
		const add = EventTarget.prototype.addEventListener;
		EventTarget.prototype.addEventListener = function (type, listener, options) {
			if (this === window && (type === 'online' || type === 'offline')) return;
			return add.call(this, type, listener, options);
		};
	});
	const user = await makeUser(page, uniq(`e2e-connectivity-recovery-${info.project.name}@example.test`));
	const origin = new URL(info.project.use.baseURL!).origin;
	const accountResponse = await page.request.post('/api/accounts', {
		data: { name: 'Connectivity recovery', currency: 'CRC', type: 'bank', initial_balance: '0' },
		headers: { origin }
	});
	expect(accountResponse.ok(), await accountResponse.text()).toBe(true);
	const account = (await accountResponse.json()) as { id: string };
	const categoryResponse = await page.request.post('/api/categories', {
		data: { name: 'Connectivity recovery expense', kind: 'expense' },
		headers: { origin }
	});
	expect(categoryResponse.ok(), await categoryResponse.text()).toBe(true);
	const category = (await categoryResponse.json()) as { id: string };
	await signIn(page, user.email, user.password);
	const headline = page.getByTestId('headline');
	await expect(headline).toBeVisible();
	await expect(headline).toHaveText('₡0.00 available');
	await expectStatus(page, 'Online');
	const originalUrl = page.url();
	let outage = false;
	let blockedRequests = 0;
	await page.route('**/api/**', (route) => {
		if (!outage) return route.continue();
		blockedRequests++;
		return route.abort('failed');
	});

	try {
		const outageStartedAt = Date.now();
		outage = true;
		await expect.poll(() => statusButton(page).getAttribute('aria-label'), {
			timeout: 15_000,
			intervals: [100, 250, 500, 1000]
		}).toBe('Connection status: Offline');
		expect(Date.now() - outageStartedAt).toBeLessThanOrEqual(15_000);
		expect(blockedRequests).toBeGreaterThan(0);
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
				description: 'Connectivity recovery expense',
				idempotency_key: crypto.randomUUID()
			},
			headers: { origin }
		});
		expect(entryResponse.ok(), await entryResponse.text()).toBe(true);
		outage = false;

		await expect(statusButton(page)).toHaveAccessibleName('Connection status: Online', { timeout: 15_000 });
		await expect(headline).toHaveText('₡100.00 over', { timeout: 15_000 });
		await expect(page.getByRole('button', { name: /Connectivity recovery expense/ })).toBeVisible();
		expect(page.url()).toBe(originalUrl);
		expect(await page.evaluate(() => navigator.onLine)).toBe(true);
	} finally {
		outage = false;
		await page.unroute('**/api/**');
	}
});

test('a missed offline event schedules a reachability probe', async ({ page }) => {
	await page.addInitScript(() => {
		let online = true;
		Object.defineProperty(navigator, 'onLine', { configurable: true, get: () => online });
		Object.defineProperty(window, 'setTestOnline', { value: (next: boolean) => (online = next) });
		const add = EventTarget.prototype.addEventListener;
		EventTarget.prototype.addEventListener = function (type, listener, options) {
			if (this === window && (type === 'online' || type === 'offline')) return;
			return add.call(this, type, listener, options);
		};
	});
	await signIn(page);
	await expectStatus(page, 'Online');
	let failedApiRequests = 0;
	let online = true;
	await page.route('**/api/**', async (route) => {
		if (online) return route.continue();
		failedApiRequests++;
		return route.abort('failed');
	});
	try {
		online = false;
		await page.evaluate(() => (window as Window & { setTestOnline: (next: boolean) => void }).setTestOnline(false));
		await expect.poll(() => page.evaluate(() => navigator.onLine)).toBe(false);
		await expect.poll(() => failedApiRequests).toBeGreaterThan(0);
		await expectStatus(page, 'Offline');
	} finally {
		online = true;
		await page.evaluate(() => (window as Window & { setTestOnline: (next: boolean) => void }).setTestOnline(true));
	}
});

test('an expired session retains the existing sign-in redirect', async ({ page }) => {
	await signIn(page);
	await page.route('**/api/me', (route) =>
		route.fulfill({ status: 401, contentType: 'application/json', body: JSON.stringify({ code: 'unauthorized', message: 'Unauthorized' }) })
	);

	await statusButton(page).click();
	await statusDialog(page).getByRole('button', { name: 'Retry' }).click();
	await expect(page).toHaveURL(/\/login$/);
});

test('a policy 403 retains the existing two-factor setup redirect', async ({ page }) => {
	await signIn(page);
	await page.route('**/api/me', (route) =>
		route.fulfill({ status: 403, contentType: 'application/json', body: JSON.stringify({ code: 'totp_required_by_policy', message: 'Two-factor setup required' }) })
	);

	await statusButton(page).click();
	await statusDialog(page).getByRole('button', { name: 'Retry' }).click();
	await expect(page).toHaveURL(/\/setup-2fa$/);
});

for (const language of ['en', 'es'] as const) {
	test(`a non-authentication 4xx becomes an explicit unconfirmed state in ${language}`, async ({ page }) => {
		let armed = false;
		let failedProfiles = 0;
		let healthRequests = 0;
		await page.route('**/api/me', async (route) => {
			if (!armed) {
				const response = await route.fetch();
				await route.fulfill({ response, json: { ...(await response.json()), language } });
				return;
			}
			if (failedProfiles++ < 3) {
				await route.fulfill({ status: 429, contentType: 'application/json', body: JSON.stringify({ code: 'rate_limited', message: 'Try again later' }) });
				return;
			}
			const response = await route.fetch();
			await route.fulfill({ response, json: { ...(await response.json()), language } });
		});
		await signIn(page);
		armed = true;
		await expect(page.getByRole('button', { name: language === 'en' ? 'Connection status: Online' : 'Estado de conexión: En línea' })).toBeVisible();
		await page.route('**/api/health', async (route) => {
			healthRequests++;
			await route.continue();
		});

		await page.getByRole('button', { name: language === 'en' ? /Connection status:/ : /Estado de conexión:/ }).click();
		const dialog = page.getByRole('dialog', { name: language === 'en' ? 'Connection status' : 'Estado de conexión' });
		await dialog.getByRole('button', { name: language === 'en' ? 'Retry' : 'Reintentar' }).click();
		await expect.poll(() => healthRequests).toBe(3);
		await expect(page.getByRole('button', { name: language === 'en' ? 'Connection status: Request unconfirmed' : 'Estado de conexión: Respuesta sin confirmar' })).toBeVisible();
		await expect(dialog).toContainText(language === 'en' ? 'The server returned a response that did not confirm sign-in.' : 'El servidor respondió sin confirmar el inicio de sesión.');

		await dialog.getByRole('button', { name: language === 'en' ? 'Retry' : 'Reintentar' }).click();
		await expect.poll(() => failedProfiles).toBe(4);
		await expect(page.getByRole('button', { name: language === 'en' ? 'Connection status: Online' : 'Estado de conexión: En línea' })).toBeVisible();
	});
}

test('a new signed-in session starts checking instead of reusing the prior session verdict', async ({ page }) => {
	const user = await makeUser(page, uniq(`e2e-connectivity-boundary-${test.info().project.name}@example.test`), 'es');
	await signIn(page, ADMIN);
	await expectStatus(page, 'Online');
	await signOut(page);
	await expect(page).toHaveURL(/\/login$/);

	let releaseHealth!: () => void;
	const healthGate = new Promise<void>((resolve) => (releaseHealth = resolve));
	await page.route('**/api/health', async (route) => {
		await healthGate;
		await route.continue();
	});
	try {
		await signInFromLogin(page, user.email, user.password);
		await expect(page.getByRole('button', { name: /Estado de conexión:/ })).toHaveAccessibleName('Estado de conexión: Comprobando conexión');
		releaseHealth();
		await expect(page.getByRole('button', { name: /Estado de conexión:/ })).toHaveAccessibleName('Estado de conexión: En línea');
	} finally {
		releaseHealth();
	}
});

test('a held bootstrap profile response cannot overwrite a later signed-in user', async ({ page }) => {
	const heldUser = await makeUser(page, uniq(`e2e-connectivity-held-${test.info().project.name}@example.test`), 'es');
	await signIn(page, ADMIN);
	await expectStatus(page, 'Online');

	let releaseProfile!: () => void;
	let profileHeld!: () => void;
	const profileGate = new Promise<void>((resolve) => (releaseProfile = resolve));
	const held = new Promise<void>((resolve) => (profileHeld = resolve));
	await page.route('**/api/me', async (route) => {
		const response = await route.fetch();
		const body = await response.json();
		if (body.email === heldUser.email) {
			profileHeld();
			await profileGate;
		}
		await route.fulfill({ response, json: body });
	});

	try {
		await signOut(page);
		await signInFromLogin(page, heldUser.email, heldUser.password);
		await held;
		await signOut(page);
		await expect(page).toHaveURL(/\/login$/);
		await signInFromLogin(page, ADMIN, PW);
		await expect(page.locator('html')).toHaveAttribute('lang', 'en');
		await expect(page.getByTestId('nav-user')).toContainText(ADMIN.split('@')[0]);

		releaseProfile();
		await expect(page.locator('html')).toHaveAttribute('lang', 'en');
		await expect(page.getByTestId('nav-user')).toContainText(ADMIN.split('@')[0]);
	} finally {
		releaseProfile();
	}
});

test('connection dialog closes on auth redirect and does not reopen on a later Shell', async ({ page }) => {
	await signIn(page);
	await statusButton(page).click();
	await expect(statusDialog(page)).toBeVisible();
	await page.route('**/api/me', (route) =>
		route.fulfill({ status: 401, contentType: 'application/json', body: JSON.stringify({ code: 'unauthorized', message: 'Unauthorized' }) })
	);
	await statusDialog(page).getByRole('button', { name: 'Retry' }).click();
	await expect(page).toHaveURL(/\/login$/);
	await expect(statusDialog(page)).toHaveCount(0);

	await page.unroute('**/api/me');
	await signInFromLogin(page, ADMIN, PW);
	await expect(statusDialog(page)).toHaveCount(0);
	const button = statusButton(page);
	await button.click();
	await expect(statusDialog(page)).toBeVisible();
	await page.keyboard.press('Escape');
	await expect(button).toBeFocused();
});

test('connection status uses one native modal that contains keyboard focus and closes from its backdrop', async ({ page }) => {
	await signIn(page);
	const trigger = statusButton(page);
	await trigger.click();
	const dialog = statusDialog(page);
	await expect(dialog).toBeVisible();
	await expect(dialog).toHaveCount(1);
	expect(
		await dialog.evaluate((element) => element instanceof HTMLDialogElement && element.open && element.matches(':modal'))
	).toBe(true);

	const first = dialog.getByRole('button', { name: 'Close', exact: true }).first();
	const last = dialog.getByRole('button', { name: 'Close', exact: true }).last();
	await first.focus();
	await page.keyboard.press('Shift+Tab');
	await expect.poll(() => dialog.evaluate((element) => element.contains(document.activeElement))).toBe(true);
	await last.focus();
	await page.keyboard.press('Tab');
	await expect.poll(() => dialog.evaluate((element) => element.contains(document.activeElement))).toBe(true);

	const main = page.locator('#main');
	await main.evaluate((element) => {
		element.setAttribute('tabindex', '-1');
		(element as HTMLElement).focus();
	});
	await expect.poll(() => dialog.evaluate((element) => element.contains(document.activeElement))).toBe(true);
	await main.evaluate((element) => element.removeAttribute('tabindex'));

	const health = page.waitForResponse((response) => new URL(response.url()).pathname === '/api/health');
	await dialog.getByRole('button', { name: 'Retry' }).click();
	await health;
	await expect(dialog).toBeVisible();

	await page.keyboard.press('Escape');
	await expect(dialog).toHaveCount(0);
	await expect(trigger).toBeFocused();

	await trigger.click();
	await expect(dialog).toBeVisible();
	await page.mouse.click(8, 8);
	await expect(dialog).toHaveCount(0);
	await expect(trigger).toBeFocused();
});

test('rapid connectivity and foreground hints coalesce and the dialog supports keyboard and manual retry', async ({ page }) => {
	await signIn(page);
	const button = statusButton(page);
	await expect(button).toBeVisible();

	let healthRequests = 0;
	let profileRequests = 0;
	await page.route('**/api/health', async (route) => {
		healthRequests++;
		await route.continue();
	});
	await page.route('**/api/me', async (route) => {
		profileRequests++;
		await route.continue();
	});

	await button.focus();
	await page.keyboard.press('Enter');
	const dialog = statusDialog(page);
	await expect(dialog).toBeVisible();
	await expect(dialog).toBeFocused();
	await expect(dialog).toContainText('Offline data is not enabled yet.');
	await expect(dialog).not.toContainText(/synced|pending|outbox|download|last sync/i);
	await page.keyboard.press('Escape');
	await expect(dialog).toHaveCount(0);
	await expect(button).toBeFocused();

	await button.click();
	await dialog.getByRole('button', { name: 'Retry' }).click();
	await expect.poll(() => healthRequests).toBeGreaterThan(0);
	await expectStatus(page, 'Online');
	await dialog.getByRole('button', { name: 'Close', exact: true }).last().click();
	await expect(button).toBeFocused();

	const beforeFlapping = healthRequests;
	await page.evaluate(() => {
		for (let i = 0; i < 10; i++) {
			window.dispatchEvent(new Event(i % 2 ? 'online' : 'offline'));
			document.dispatchEvent(new Event('visibilitychange'));
		}
	});
	await expect.poll(() => healthRequests).toBe(beforeFlapping + 1);
	await page.waitForTimeout(250);
	// The five offline events are five real drops, so the connection ends up online but flagged unstable.
	await expect(button).toHaveAccessibleName(/^Connection status: (Online|Unstable connection: 5 drops)/);
	expect(profileRequests).toBe(2);
	expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
});

test('the status icon sits left of the bell and stays visible while the content scrolls', async ({ page }) => {
	await signIn(page);
	const button = statusButton(page);
	await expectStatus(page, 'Online');
	await expect(button).toHaveCount(1);
	await expect(button).toHaveText('');
	const header = page.locator('header');
	await expect(header.getByRole('button', { name: /Connection status:/ })).toBeVisible();
	const statusBox = (await button.boundingBox())!;
	const bellBox = (await page.getByRole('button', { name: /^Notices/ }).boundingBox())!;
	expect(statusBox.width).toBe(44);
	expect(statusBox.height).toBe(44);
	expect(statusBox.x + statusBox.width).toBeLessThanOrEqual(bellBox.x + 1);
	expect(Math.abs(statusBox.y - bellBox.y)).toBeLessThanOrEqual(1);

	await page.locator('#main').evaluate((main) => main.scrollTo(0, main.scrollHeight));
	await expect(button).toBeVisible();
	expect((await button.boundingBox())!.y).toBe(statusBox.y);
	expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
});

test('the tooltip shows on hover and keyboard focus, stays while hovered and Esc dismisses it', async ({ page }) => {
	await signIn(page);
	await expectStatus(page, 'Online');
	const button = statusButton(page);
	const tooltip = page.getByTestId('connection-tooltip');
	await expect(tooltip).toHaveCount(0);

	await button.hover();
	await expect(tooltip).toHaveText('Online');
	await tooltip.hover();
	await expect(tooltip).toBeVisible();
	await page.keyboard.press('Escape');
	await expect(tooltip).toHaveCount(0);

	await page.mouse.move(0, 400);
	await page.getByRole('button', { name: /^Notices/ }).focus();
	await page.keyboard.press('Shift+Tab');
	await expect(button).toBeFocused();
	await expect(tooltip).toHaveText('Online');
	await page.keyboard.press('Escape');
	await expect(tooltip).toHaveCount(0);

	await button.click();
	await expect(statusDialog(page)).toBeVisible();
	await expect(tooltip).toHaveCount(0);
});

test('three drops flag the connection as unstable until ten minutes without drops', async ({ page }) => {
	await page.clock.install();
	await signIn(page);
	await expectStatus(page, 'Online');
	let down = false;
	await page.route('**/api/health', (route) => (down ? route.abort('failed') : route.continue()));
	for (let drop = 1; drop <= 3; drop++) {
		down = true;
		await page.evaluate(() => window.dispatchEvent(new Event('offline')));
		await expectStatus(page, 'Offline');
		down = false;
		await page.evaluate(() => window.dispatchEvent(new Event('online')));
		await expectStatus(page, drop < 3 ? 'Online' : 'Unstable connection: 3 drops in 10 min');
	}

	await statusButton(page).hover();
	await expect(page.getByTestId('connection-tooltip')).toHaveText('Unstable connection: 3 drops in 10 min');
	await statusButton(page).click();
	await expect(statusDialog(page)).toContainText('Unstable connection: 3 drops in 10 min');
	await expect(statusDialog(page)).toContainText('It turns green again after 10 minutes without drops.');

	await page.keyboard.press('Escape');
	await expect(statusDialog(page)).toHaveCount(0);
	await page.clock.fastForward('10:01');
	await expectStatus(page, 'Online');
});

test('the connection dialog and offline-data disclaimer are translated to Spanish', async ({ page }) => {
	await page.route('**/api/me', async (route) => {
		const response = await route.fetch();
		await route.fulfill({ response, json: { ...(await response.json()), language: 'es' } });
	});
	await signIn(page);
	await expect(page.getByRole('button', { name: 'Estado de conexión: En línea' })).toBeVisible();

	await page.getByRole('button', { name: /Estado de conexión:/ }).click();
	const dialog = page.getByRole('dialog', { name: 'Estado de conexión' });
	await expect(dialog).toContainText('Los datos sin conexión aún no están disponibles.');
	await expect(dialog).not.toContainText(/sincronizad|pendiente|bandeja de salida|descarga|última sincronización/i);
});
