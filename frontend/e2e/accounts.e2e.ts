import { expect, test } from '@playwright/test';
import { makeUser, uniq } from './helpers';

const formatMoney = (amount: string, currency: string, lang: 'en' | 'es') =>
	new Intl.NumberFormat(lang === 'es' ? 'es-CR' : 'en-US', {
		style: 'currency',
		currencyDisplay: 'narrowSymbol',
		currency,
		minimumFractionDigits: 2,
		maximumFractionDigits: 2
	}).format(amount as unknown as number);

const origin = (baseURL: string) => new URL(baseURL).origin;
async function expectNoHorizontalScroll(page: import('@playwright/test').Page) {
	const [scrollWidth, innerWidth] = await page.evaluate(() => [document.documentElement.scrollWidth, window.innerWidth]);
	expect(scrollWidth).toBeLessThanOrEqual(innerWidth);
}

test('account_crud', async ({ page }, info) => {
	await makeUser(page, uniq(`e2e-account-crud-${info.project.name}@example.test`));
	await page.goto('/accounts');
	await expectNoHorizontalScroll(page);
	await page.getByRole('button', { name: 'New account' }).click();
	await page.getByLabel('Name').fill('E2E Casa');
	await page.getByLabel('Type').selectOption('bank');
	await page.getByLabel('Currency').selectOption('CRC');
	await page.getByLabel('Initial balance').fill('1000.50');
	await page.getByRole('button', { name: 'Save' }).click();

	const row = page.getByRole('link', { name: /E2E Casa/ });
	await expect(row).toContainText(formatMoney('1000.50', 'CRC', 'en'));
	await row.click();
	await expectNoHorizontalScroll(page);
	await page.getByLabel('Name').fill('E2E Casa renamed');
	await page.getByLabel('Balance limit').fill('500');
	await page.getByLabel('Archived').check();
	await Promise.all([
		page.waitForResponse((response) => response.request().method() === 'PATCH' && response.url().includes('/api/accounts/')),
		page.getByRole('button', { name: 'Save' }).click()
	]);
	await expect(page.getByLabel('Name')).toHaveValue('E2E Casa renamed');
	await page.getByRole('link', { name: '← Accounts' }).click();
	await expect(page.getByRole('link', { name: /E2E Casa renamed/ })).toContainText('Archived');

	await page.getByRole('link', { name: /E2E Casa renamed/ }).click();
	page.once('dialog', (dialog) => dialog.accept());
	await page.getByRole('button', { name: 'Delete account' }).click();
	await expect(page).toHaveURL(/\/settings\?tab=accounts$/);
	await expect(page.getByText('E2E Casa renamed')).toHaveCount(0);
});

test('account_sharing', async ({ page }, info) => {
	const owner = await makeUser(page, uniq(`e2e-share-owner-${info.project.name}@example.test`));
	const other = await makeUser(page, uniq(`e2e-share-other-${info.project.name}@example.test`));
	const baseURL = info.project.use.baseURL!;
	let response = await page.request.post('/api/auth/login', { data: owner, headers: { origin: origin(baseURL) } });
	expect(response.ok()).toBe(true);
	response = await page.request.post('/api/accounts', {
		data: { name: 'E2E Shared', currency: 'CRC', type: 'bank', initial_balance: '0' },
		headers: { origin: origin(baseURL) }
	});
	expect(response.ok()).toBe(true);
	const account = (await response.json()) as { id: string };

	await page.goto(`/accounts/${account.id}`);
	await expectNoHorizontalScroll(page);
	await page.getByLabel('Share with email').fill(other.email);
	await page.getByLabel('Permission').selectOption('view');
	await page.getByRole('button', { name: 'Add person' }).click();
	await expect(page.getByText(other.email)).toBeVisible();

	response = await page.request.post('/api/auth/login', { data: other, headers: { origin: origin(baseURL) } });
	expect(response.ok()).toBe(true);
	await page.goto('/accounts');
	await expect(page.getByRole('link', { name: /E2E Shared/ })).toBeVisible();
	await expect(page.getByLabel('Shared account')).toBeVisible();
	await page.getByRole('link', { name: /E2E Shared/ }).click();
	await expect(page.getByRole('button', { name: 'Save' })).toHaveCount(0);

	response = await page.request.post('/api/auth/login', { data: owner, headers: { origin: origin(baseURL) } });
	expect(response.ok()).toBe(true);
	await page.goto(`/accounts/${account.id}`);
	const shareUrl = `**/api/accounts/${account.id}/shares`;
	const rejectPermission = (route: import('@playwright/test').Route) =>
		route.request().method() === 'PUT'
			? route.fulfill({ status: 403, contentType: 'application/json', body: JSON.stringify({ code: 'forbidden', message: 'forbidden' }) })
			: route.continue();
	await page.route(shareUrl, rejectPermission);
	await page.getByLabel(`Permission for ${other.email}`).selectOption('edit');
	await expect(page.getByRole('alert')).toHaveText('You are not allowed to do that.');
	await expect(page.getByLabel(`Permission for ${other.email}`)).toHaveValue('view');
	await page.unroute(shareUrl, rejectPermission);
	await Promise.all([
		page.waitForResponse((res) => res.request().method() === 'PUT' && res.url().endsWith(`/api/accounts/${account.id}/shares`)),
		page.getByLabel(`Permission for ${other.email}`).selectOption('edit')
	]);
	await page.getByRole('button', { name: `Remove ${other.email}` }).click();

	response = await page.request.post('/api/auth/login', { data: other, headers: { origin: origin(baseURL) } });
	expect(response.ok()).toBe(true);
	await page.goto('/accounts');
	await expect(page.getByText('E2E Shared')).toHaveCount(0);
});

for (const [language, locale, message] of [
	['en', 'en-US', 'Enter a name (up to 100 characters).'],
	['es', 'es-CR', 'Escribe un nombre (hasta 100 caracteres).']
] as const) {
	test.describe(`account errors in ${language}`, () => {
		test.use({ locale });
		test('account_errors_translated', async ({ page }, info) => {
			await makeUser(page, uniq(`e2e-account-error-${language}-${info.project.name}@example.test`), language);
			await page.goto('/accounts');
			await page.getByRole('button', { name: language === 'es' ? 'Nueva cuenta' : 'New account' }).click();
			await page.getByLabel(language === 'es' ? 'Nombre' : 'Name').fill(' ');
			await page.getByRole('button', { name: language === 'es' ? 'Guardar' : 'Save' }).click();
			await expect(page.getByRole('alert')).toHaveText(message);
		});
	});
}

test.describe('account order', () => {
	const rows = (page: import('@playwright/test').Page) => page.locator('main li[data-id]');
	async function seed(page: import('@playwright/test').Page, info: import('@playwright/test').TestInfo, tag: string) {
		await makeUser(page, uniq(`e2e-order-${tag}-${info.project.name}@example.test`));
		for (const name of ['E2E Alpha', 'E2E Bravo', 'E2E Charlie']) {
			const res = await page.request.post('/api/accounts', { data: { name, currency: 'CRC', type: 'bank', initial_balance: '0' }, headers: { origin: origin(info.project.use.baseURL!) } });
			expect(res.ok()).toBe(true);
		}
	}
	const panelBtn = (page: import('@playwright/test').Page) => page.locator('header button[aria-controls="accounts-panel"]').locator('visible=true').first();
	const entryOptions = async (page: import('@playwright/test').Page) => {
		await page.goto('/expenses');
		await page.getByRole('button', { name: 'New entry' }).click();
		return page.getByRole('dialog', { name: 'New expense' }).getByLabel('Account').locator('option');
	};

	test('order_by_buttons_in_settings', async ({ page }, info) => {
		await seed(page, info, 'btn');
		await page.goto('/settings?tab=accounts');
		await expect(rows(page)).toHaveText([/E2E Alpha/, /E2E Bravo/, /E2E Charlie/]);
		await expect(page.getByRole('button', { name: 'Move E2E Alpha up' })).toBeDisabled();
		await expectNoHorizontalScroll(page);
		await Promise.all([
			page.waitForResponse((r) => r.request().method() === 'PUT' && r.url().endsWith('/api/accounts/order') && r.ok()),
			page.getByRole('button', { name: 'Move E2E Charlie up' }).click()
		]);
		await expect(rows(page)).toHaveText([/E2E Alpha/, /E2E Charlie/, /E2E Bravo/]);
		await page.reload();
		await expect(rows(page)).toHaveText([/E2E Alpha/, /E2E Charlie/, /E2E Bravo/]);
		await expect(entryOptions(page)).resolves.toHaveText(['E2E Alpha · CRC', 'E2E Charlie · CRC', 'E2E Bravo · CRC']);
	});

	test('order_failure_reverts', async ({ page }, info) => {
		await seed(page, info, 'fail');
		await page.goto('/settings?tab=accounts');
		await expect(rows(page)).toHaveCount(3);
		await page.route('**/api/accounts/order', (route) => route.fulfill({ status: 400, contentType: 'application/json', body: JSON.stringify({ code: 'invalid_account_order', message: 'x' }) }));
		await page.getByRole('button', { name: 'Move E2E Bravo down' }).click();
		await expect(page.getByRole('alert')).toHaveText('The account order could not be saved. Reload and try again.');
		await expect(rows(page)).toHaveText([/E2E Alpha/, /E2E Bravo/, /E2E Charlie/]);
	});

	test('order_overlapping_saves_end_consistent', async ({ page }, info) => {
		await seed(page, info, 'overlap');
		await page.goto('/settings?tab=accounts');
		await expect(rows(page)).toHaveCount(3);
		let puts = 0;
		await page.route('**/api/accounts/order', async (route) => {
			if (route.request().method() !== 'PUT') return route.continue();
			// First save is slow and fine, the second is refused.
			if (++puts === 1) {
				await new Promise((r) => setTimeout(r, 700));
				return route.continue();
			}
			return route.fulfill({ status: 400, contentType: 'application/json', body: JSON.stringify({ code: 'invalid_account_order', message: 'x' }) });
		});
		await page.getByRole('button', { name: 'Move E2E Charlie up' }).click();
		await page.getByRole('button', { name: 'Move E2E Alpha down' }).click();
		await expect(page.getByRole('alert')).toHaveText('The account order could not be saved. Reload and try again.');
		// UI shows what the server kept (the first save), also after a reload.
		await expect(rows(page)).toHaveText([/E2E Alpha/, /E2E Charlie/, /E2E Bravo/]);
		expect(puts).toBe(2);
		await page.unroute('**/api/accounts/order');
		await page.reload();
		await expect(rows(page)).toHaveText([/E2E Alpha/, /E2E Charlie/, /E2E Bravo/]);
	});

	test('order_move_during_resync_survives_stale_reload', async ({ page }, info) => {
		await seed(page, info, 'stale');
		await page.goto('/settings?tab=accounts');
		await expect(rows(page)).toHaveCount(3);
		let release!: () => void;
		const held = new Promise<void>((r) => (release = r));
		let failedOnce = false,
			holding = false;
		await page.route('**/api/accounts/order', (route) => {
			if (failedOnce) return route.continue();
			failedOnce = true;
			return route.fulfill({ status: 400, contentType: 'application/json', body: JSON.stringify({ code: 'invalid_account_order', message: 'x' }) });
		});
		// The reload that follows the failed save answers only once the user has moved something else.
		await page.route('**/api/accounts', async (route) => {
			if (route.request().method() !== 'GET' || !failedOnce || holding) return route.continue();
			holding = true;
			const res = await route.fetch(); // the server's order at this moment: the stale one
			await held;
			return route.fulfill({ response: res });
		});
		await page.getByRole('button', { name: 'Move E2E Charlie up' }).click();
		await expect.poll(() => holding).toBe(true);
		await page.getByRole('button', { name: 'Move E2E Alpha down' }).click();
		const second = page.waitForResponse((r) => r.request().method() === 'PUT' && r.url().endsWith('/api/accounts/order'));
		release();
		await second; // the queued save runs only after the stale reload has landed (or been dropped)
		await expect(rows(page)).toHaveText([/E2E Charlie/, /E2E Alpha/, /E2E Bravo/]);
		await expect.poll(async () => (await (await page.request.get('/api/accounts')).json()).map((a: { name: string }) => a.name)).toEqual(['E2E Charlie', 'E2E Alpha', 'E2E Bravo']);
	});

	test('order_keyboard_moves_repeat', async ({ page }, info) => {
		await seed(page, info, 'kbd');
		await page.goto('/settings?tab=accounts');
		await expect(rows(page)).toHaveCount(3);
		const grip = page.getByRole('button', { name: 'Reorder E2E Alpha by dragging' });
		await grip.focus();
		// page.keyboard (not locator.press) so a lost focus would show.
		await page.keyboard.press('ArrowDown');
		await page.keyboard.press('ArrowDown');
		await expect(rows(page)).toHaveText([/E2E Bravo/, /E2E Charlie/, /E2E Alpha/]);
		await expect(grip).toBeFocused();
		await page.keyboard.press('ArrowUp');
		await expect(rows(page)).toHaveText([/E2E Bravo/, /E2E Alpha/, /E2E Charlie/]);
	});

	test('order_by_drag_in_panel', async ({ page }, info) => {
		await seed(page, info, 'drag');
		await page.goto('/expenses');
		await panelBtn(page).click();
		const panel = page.getByRole('dialog', { name: 'Period and accounts' });
		const list = panel.locator('li[data-id]');
		await expect(list).toHaveText([/E2E Alpha/, /E2E Bravo/, /E2E Charlie/]);
		const grip = (await panel.getByRole('button', { name: 'Reorder E2E Charlie by dragging' }).boundingBox())!;
		const top = (await list.first().boundingBox())!;
		await page.mouse.move(grip.x + grip.width / 2, grip.y + grip.height / 2);
		await page.mouse.down();
		await page.mouse.move(grip.x + grip.width / 2, (grip.y + top.y) / 2 + 20, { steps: 5 });
		await page.mouse.move(grip.x + grip.width / 2, top.y + 4, { steps: 5 });
		await Promise.all([
			page.waitForResponse((r) => r.request().method() === 'PUT' && r.url().endsWith('/api/accounts/order') && r.ok()),
			page.mouse.up()
		]);
		await expect(list).toHaveText([/E2E Charlie/, /E2E Alpha/, /E2E Bravo/]);
		// Keyboard on the grip moves the row too.
		await Promise.all([
			page.waitForResponse((r) => r.request().method() === 'PUT' && r.url().endsWith('/api/accounts/order') && r.ok()),
			panel.getByRole('button', { name: 'Reorder E2E Charlie by dragging' }).press('ArrowDown')
		]);
		await expect(list).toHaveText([/E2E Alpha/, /E2E Charlie/, /E2E Bravo/]);
		await page.reload();
		await panelBtn(page).click();
		await expect(panel.locator('li[data-id]')).toHaveText([/E2E Alpha/, /E2E Charlie/, /E2E Bravo/]);
		await expect(entryOptions(page)).resolves.toHaveText(['E2E Alpha · CRC', 'E2E Charlie · CRC', 'E2E Bravo · CRC']);
	});
});
