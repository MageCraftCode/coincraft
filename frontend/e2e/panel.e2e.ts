import { expect, test, type Page, type TestInfo } from '@playwright/test';
import { ADMIN, makeUser, PW, crToday, crAt } from './helpers';

const money = (amount: string, currency: string) =>
	new Intl.NumberFormat('en-US', { style: 'currency', currencyDisplay: 'narrowSymbol', currency, minimumFractionDigits: 2, maximumFractionDigits: 2 }).format(amount as unknown as number);

async function post(page: Page, path: string, data: object, method: 'post' | 'put' | 'patch' = 'post') {
	const response = await page.request[method](path, { data, headers: { origin: new URL(page.url() === 'about:blank' ? 'http://localhost:8088' : page.url()).origin } });
	expect(response.ok(), await response.text()).toBe(true);
	return response.json();
}
const login = (page: Page, email: string, password = PW) => post(page, '/api/auth/login', { email, password });

/** A (CRC), B (USD) own the viewer; C (CRC) is shared by someone else; D is archived. Leaves the viewer signed in. */
async function seed(page: Page, info: TestInfo, tag: string, month = crToday().slice(0, 7)) {
	const stamp = `${info.project.name}-${crypto.randomUUID().slice(0, 8)}`;
	const mail = (who: string) => `e2e-panel-${tag}-${who}-${stamp}@example.test`;
	await makeUser(page, mail('me'));
	await makeUser(page, mail('owner'));
	const c = (await post(page, '/api/accounts', { name: 'E2E C', currency: 'CRC', type: 'bank', initial_balance: '300' })) as { id: string };
	await post(page, `/api/accounts/${c.id}/shares`, { email: mail('me'), permission: 'view' }, 'put');
	await login(page, ADMIN);
	await post(page, `/api/admin/fx/rates/${crToday()}`, { buy: '500', sell: '510' }, 'put');
	await login(page, mail('me'));
	const a = (await post(page, '/api/accounts', { name: 'E2E A', currency: 'CRC', type: 'bank', initial_balance: '100000' })) as { id: string };
	const b = (await post(page, '/api/accounts', { name: 'E2E B', currency: 'USD', type: 'bank', initial_balance: '200' })) as { id: string };
	const d = (await post(page, '/api/accounts', { name: 'E2E D', currency: 'CRC', type: 'bank', initial_balance: '5' })) as { id: string };
	const archive = await page.request.patch(`/api/accounts/${d.id}`, { data: { archived: true }, headers: { origin: 'http://localhost:8088' } });
	expect(archive.ok()).toBe(true);
	const expense = (account: string, amount: string, at: string, description: string) =>
		post(page, '/api/entries', { kind: 'expense', amount, account_id: account, occurred_at: crAt('00:12', at), description, idempotency_key: crypto.randomUUID() });
	return { a, b, month, expense };
}

const toggleBtn = (page: Page) => page.locator('header button[aria-controls="accounts-panel"]').locator('visible=true').first();
const panel = (page: Page) => page.getByRole('dialog', { name: 'Period and accounts' });
async function openPanel(page: Page) {
	await toggleBtn(page).click();
	await expect(panel(page)).toBeVisible();
	return panel(page);
}
const expensesTotal = (page: Page) => page.locator('nav a[href="/expenses"]');

test('panel_lists_accounts', async ({ page }, info) => {
	await seed(page, info, 'list');
	await page.goto('/expenses');
	const p = await openPanel(page);
	const row = (name: string) => p.getByRole('listitem').filter({ hasText: name });
	await expect(row('E2E A')).toContainText(money('100000', 'CRC'));
	await expect(row('E2E B')).toContainText(money('200', 'USD'));
	await expect(row('E2E B')).toContainText(/≈\s*₡/);
	await expect(row('E2E C')).toContainText(money('300', 'CRC'));
	await expect(row('E2E C').getByLabel('Shared account')).toBeVisible();
	await expect(row('E2E A').getByLabel('Shared account')).toHaveCount(0);
	await expect(p.getByText('E2E D')).toHaveCount(0);
	await expect(p.getByRole('switch', { name: 'Include all accounts' })).toHaveAttribute('aria-checked', 'true');
	await p.getByRole('switch', { name: 'Include all accounts' }).click();
	await expect(p.getByRole('switch', { name: 'Include E2E A' })).toHaveAttribute('aria-checked', 'false');
	await expect(p.getByRole('link', { name: 'Edit accounts' })).toHaveAttribute('href', '/settings?tab=accounts');
});

test('toggle_survives_one_failed_save', async ({ page }, info) => {
	await seed(page, info, 'patch503');
	let patches = 0;
	await page.route('**/api/me', (route) => {
		if (route.request().method() !== 'PATCH' || ++patches > 1) return route.continue();
		return route.fulfill({ status: 503, contentType: 'application/json', body: JSON.stringify({ code: 'unavailable', message: 'x' }) });
	});
	await page.goto('/expenses');
	const p = await openPanel(page);
	await p.getByRole('switch', { name: 'Include E2E A' }).click();
	await expect.poll(() => patches).toBe(2); // the one retry went through
	await page.waitForTimeout(500);
	await expect(p.getByRole('switch', { name: 'Include E2E A' })).toHaveAttribute('aria-checked', 'false');
});

test('failed_first_save_then_second_toggle_ends_with_both', async ({ page }, info) => {
	await seed(page, info, 'twotoggles');
	let patches = 0;
	await page.route('**/api/me', async (route) => {
		if (route.request().method() !== 'PATCH') return route.continue();
		if (++patches > 1) return route.continue();
		await new Promise((r) => setTimeout(r, 600)); // the first save fails late, after the second toggle was sent
		return route.fulfill({ status: 503, contentType: 'application/json', body: JSON.stringify({ code: 'unavailable', message: 'x' }) });
	});
	await page.goto('/expenses');
	const p = await openPanel(page);
	await p.getByRole('switch', { name: 'Include E2E A' }).click();
	await p.getByRole('switch', { name: 'Include E2E B' }).click();
	await page.waitForTimeout(1500);
	await expect(p.getByRole('switch', { name: 'Include E2E A' })).toHaveAttribute('aria-checked', 'false');
	await expect(p.getByRole('switch', { name: 'Include E2E B' })).toHaveAttribute('aria-checked', 'false');
	const me = (await (await page.request.get('/api/me')).json()) as { hidden_accounts: string[] };
	expect(me.hidden_accounts).toHaveLength(2);
});

test('slow_first_save_cannot_land_after_the_second', async ({ page }, info) => {
	await seed(page, info, 'order');
	let patches = 0;
	await page.route('**/api/me', async (route) => {
		if (route.request().method() !== 'PATCH') return route.continue();
		if (++patches === 1) await new Promise((r) => setTimeout(r, 1000)); // the first save is slow but fine
		return route.continue();
	});
	await page.goto('/expenses');
	const p = await openPanel(page);
	await p.getByRole('switch', { name: 'Include E2E A' }).click();
	await p.getByRole('switch', { name: 'Include E2E B' }).click();
	await page.waitForTimeout(2000);
	const hidden = async () => ((await (await page.request.get('/api/me')).json()) as { hidden_accounts: string[] }).hidden_accounts;
	await expect(p.getByRole('switch', { name: 'Include E2E B' })).toHaveAttribute('aria-checked', 'false');
	expect(await hidden()).toHaveLength(2); // the server holds the last state the screen shows
	await page.reload();
	await expect(toggleBtn(page)).toContainText('Custom');
	await openPanel(page);
	await expect(panel(page).getByRole('switch', { name: 'Include E2E A' })).toHaveAttribute('aria-checked', 'false');
	await expect(panel(page).getByRole('switch', { name: 'Include E2E B' })).toHaveAttribute('aria-checked', 'false');
});

test('toggle_refused_twice_reverts_and_says_so', async ({ page }, info) => {
	await seed(page, info, 'patchfail');
	await page.route('**/api/me', (route) => (route.request().method() === 'PATCH' ? route.fulfill({ status: 503, contentType: 'application/json', body: JSON.stringify({ code: 'unavailable', message: 'x' }) }) : route.continue()));
	await page.goto('/expenses');
	const p = await openPanel(page);
	await p.getByRole('switch', { name: 'Include E2E A' }).click();
	await expect(p.getByRole('alert')).toHaveText('Could not save the accounts you switched off. Try again.');
	await expect(p.getByRole('switch', { name: 'Include E2E A' })).toHaveAttribute('aria-checked', 'true');
});

test('exclude_account_updates_totals', async ({ page }, info) => {
	const { a, b, expense } = await seed(page, info, 'excl');
	const today = crToday();
	await expense(a.id, '1000', today, 'E2E from A');
	await expense(b.id, '10', today, 'E2E from B');
	await page.goto('/expenses');
	await expect(expensesTotal(page)).toContainText(money('6100', 'CRC'));
	const p = await openPanel(page);
	const saved = page.waitForResponse((r) => r.request().method() === 'PATCH' && new URL(r.url()).pathname === '/api/me');
	await p.getByRole('switch', { name: 'Include E2E B' }).click();
	await expect(p.getByRole('switch', { name: 'Include E2E B' })).toHaveAttribute('aria-checked', 'false');
	await expect(expensesTotal(page)).toContainText(money('1000', 'CRC'));
	await expect(page.getByText('E2E from B')).toHaveCount(0);
	await saved; // a reload before the save lands would read the old set (the page cannot hold a reload back)
	await page.reload();
	await expect(expensesTotal(page)).toContainText(money('1000', 'CRC'));
	await expect(toggleBtn(page)).toContainText('Custom');
	// the set lives on the server: a browser with no local storage still has it
	await page.evaluate(() => localStorage.clear());
	await page.reload();
	await expect(toggleBtn(page)).toContainText('Custom');
	await expect(expensesTotal(page)).toContainText(money('1000', 'CRC'));
});

test('prev_next_month', async ({ page }, info) => {
	const { a, expense } = await seed(page, info, 'month');
	await page.addInitScript(() => localStorage.setItem('pw.period', JSON.stringify({ month: '2026-10', from: null, to: null, excluded: [] })));
	await expense(a.id, '11', '2026-10-15', 'E2E oct entry');
	await expense(a.id, '22', '2026-09-15', 'E2E sep entry');
	await page.goto('/expenses');
	await expect(page.getByText('E2E oct entry')).toBeVisible();
	const p = await openPanel(page);
	await expect(p).toContainText('October 2026');
	await p.getByRole('button', { name: 'Previous month' }).click();
	await expect(p).toContainText('September 2026');
	await expect(page.getByText('E2E sep entry')).toBeVisible();
	await expect(page.getByText('E2E oct entry')).toHaveCount(0);
});

test('custom_range', async ({ page }, info) => {
	await seed(page, info, 'range');
	await page.addInitScript(() => localStorage.setItem('pw.period', JSON.stringify({ month: '2026-10', from: null, to: null, excluded: [] })));
	await page.goto('/expenses');
	const p = await openPanel(page);
	await p.getByRole('button', { name: 'Range' }).click();
	const request = page.waitForRequest((r) => r.url().includes('/api/summary') && r.url().includes('from=2026-10-05') && r.url().includes('to=2026-10-11'));
	await p.getByLabel('From').fill('2026-10-05');
	await p.getByLabel('To').fill('2026-10-10');
	await request;
	await expect(page.locator('header')).toContainText('05 Oct – 10 Oct');
});

test('add_transfer', async ({ page }, info) => {
	await seed(page, info, 'xfer');
	await page.goto('/expenses');
	const p = await openPanel(page);
	await p.getByRole('button', { name: 'Add transfer' }).click();
	const form = page.getByRole('dialog', { name: 'New transfer' });
	await form.getByLabel('From account').selectOption({ label: 'E2E A · CRC' });
	await form.getByLabel('To account').selectOption({ label: 'E2E B · USD' });
	await form.getByLabel('Amount', { exact: true }).fill('5000');
	// Different currencies: the received amount is required before saving.
	await expect(form.getByRole('button', { name: 'Save' })).toBeDisabled();
	for (const bad of [' ', '0', '0.00']) {
		await form.getByLabel('Amount received').fill(bad);
		await expect(form.getByRole('button', { name: 'Save' })).toBeDisabled();
	}
	await form.getByLabel('Amount received').fill('10');
	await form.getByRole('button', { name: 'Save' }).click();
	await expect(form).toHaveCount(0);
	const row = (name: string) => p.getByRole('listitem').filter({ hasText: name });
	await expect(row('E2E A')).toContainText(money('95000', 'CRC'));
	await expect(row('E2E B')).toContainText(money('210', 'USD'));
});

test('transfer_retry_reuses_idempotency_key', async ({ page }, info) => {
	await seed(page, info, 'retry');
	await page.goto('/expenses');
	const p = await openPanel(page);
	await p.getByRole('button', { name: 'Add transfer' }).click();
	const form = page.getByRole('dialog', { name: 'New transfer' });
	await form.getByLabel('From account').selectOption({ label: 'E2E A · CRC' });
	await form.getByLabel('To account').selectOption({ label: 'E2E B · USD' });
	await form.getByLabel('Amount', { exact: true }).fill('5000');
	await form.getByLabel('Amount received').fill('10');
	await form.getByLabel('Description').fill('E2E retry');
	const bodies: { idempotency_key: string }[] = [];
	let first = true;
	await page.route('**/api/transfers', async (route) => {
		bodies.push(route.request().postDataJSON());
		if (first) {
			first = false;
			return route.abort();
		}
		return route.continue();
	});
	await form.getByRole('button', { name: 'Save' }).click();
	await expect(form.getByRole('alert')).toBeVisible();
	await form.getByRole('button', { name: 'Save' }).click();
	await expect(form).toHaveCount(0);
	expect(bodies).toHaveLength(2);
	expect(bodies[1].idempotency_key).toBe(bodies[0].idempotency_key);
	const entries = (await (await page.request.get(`/api/entries?month=${crToday().slice(0, 7)}`)).json()) as { description: string }[];
	expect(entries.filter((e) => e.description === 'E2E retry')).toHaveLength(2);
});

test('corrupt_stored_period_falls_back', async ({ page }, info) => {
	await seed(page, info, 'corrupt');
	const now = crToday().slice(0, 7);
	const cases: [string, string][] = [
		[JSON.stringify({ month: '2026-13', from: null, to: null, excluded: [] }), now],
		[JSON.stringify({ month: 'abc', from: null, to: null, excluded: [] }), now],
		[JSON.stringify({ month: 202610, from: null, to: null, excluded: [] }), now],
		[JSON.stringify({ month: null, from: 'junk', to: '2026-10-01', excluded: [] }), now],
		[JSON.stringify({ month: null, from: '2026-10-10', to: '2026-10-01', excluded: [] }), now],
		[JSON.stringify({ month: null, from: '2024-01-01', to: '2026-01-01', excluded: [] }), now],
		// excluded accounts used to be stored here: the leftover is dropped
		[JSON.stringify({ month: '2026-10', from: null, to: null, excluded: ['nope', 5] }), '2026-10'],
		['"junk"', now],
		['not json', now]
	];
	await page.goto('/expenses');
	for (const [raw, month] of cases) {
		await page.waitForLoadState('networkidle'); // a late save from the previous page must not overwrite the next case
		await page.evaluate((v) => localStorage.setItem('pw.period', v), raw);
		await page.reload();
		await expect(toggleBtn(page)).toBeVisible();
		await expect(page.getByText('Internal Error')).toHaveCount(0);
		const stored = await page.evaluate(() => JSON.parse(localStorage.getItem('pw.period')!));
		expect(stored.month, raw).toBe(month);
		expect(stored.excluded).toBeUndefined();
	}
});

test('invalid_range_shows_message_and_sends_nothing', async ({ page }, info) => {
	await seed(page, info, 'badrange');
	await page.addInitScript(() => localStorage.setItem('pw.period', JSON.stringify({ month: '2026-10', from: null, to: null, excluded: [] })));
	await page.goto('/expenses');
	const p = await openPanel(page);
	await p.getByRole('button', { name: 'Range' }).click();
	const validRange = page.waitForResponse((response) => {
		const url = new URL(response.url());
		return url.pathname === '/api/summary' && url.searchParams.get('from') === '2026-10-01' && url.searchParams.get('to') === '2026-10-11';
	});
	await p.getByLabel('To').fill('2026-10-10');
	await validRange;
	await expect(page.locator('header')).toContainText('01 Oct – 10 Oct');
	const sent: string[] = [];
	page.on('request', (r) => r.url().includes('/api/summary') && sent.push(r.url()));
	await p.getByLabel('From').fill('2026-10-20');
	await expect(p.getByRole('alert')).toHaveText('The start date must not be after the end date.');
	await p.getByLabel('From').fill('2025-01-01');
	await expect(p.getByRole('alert')).toHaveText('The range can be at most 400 days.');
	await page.waitForTimeout(300);
	expect(sent).toEqual([]);
	await p.getByLabel('From').fill('2026-10-05');
	await expect(p.getByRole('alert')).toHaveCount(0);
});

test('failed_summary_never_shows_old_totals', async ({ page }, info) => {
	const { a, expense } = await seed(page, info, 'stale');
	await expense(a.id, '1000', crToday(), 'E2E stale');
	await page.goto('/expenses');
	await expect(expensesTotal(page)).toContainText(money('1000', 'CRC'));
	const p = await openPanel(page);
	await page.route('**/api/summary*', (route) => route.fulfill({ status: 500, contentType: 'application/json', body: JSON.stringify({ code: 'internal', message: 'boom' }) }));
	await p.getByRole('button', { name: 'Previous month' }).click();
	await expect(p).toContainText(/\w+ \d{4}/);
	await expect(expensesTotal(page)).toHaveText(/^\s*Expenses\s*$/);
});

test('stale_excluded_ids_are_pruned', async ({ page }, info) => {
	await seed(page, info, 'prune');
	await post(page, '/api/me', { hidden_accounts: ['123e4567-e89b-42d3-a456-426614174000'] }, 'patch');
	await page.goto('/expenses');
	await expect(toggleBtn(page)).toContainText('All accounts');
});

for (const failure of ['SecurityError', 'QuotaExceededError']) {
	test(`storage_${failure}_does_not_break_pages`, async ({ page }, info) => {
		await seed(page, info, 'blocked');
		const errors: string[] = [];
		page.on('pageerror', (e) => errors.push(e.message));
		await page.addInitScript((name) => {
			const fail = () => {
				throw new DOMException('blocked', name);
			};
			Storage.prototype.setItem = fail;
			if (name === 'SecurityError') Storage.prototype.getItem = fail;
		}, failure);
		await page.goto('/expenses');
		await expect(toggleBtn(page)).toBeVisible();
		await expect(page.locator('header')).toContainText(/\d\d \w{3} – \d\d \w{3}/);
		await expect(page.getByText('Internal Error')).toHaveCount(0);
		const p = await openPanel(page);
		await p.getByRole('button', { name: 'Previous month' }).click();
		expect(errors).toEqual([]);
	});
}
