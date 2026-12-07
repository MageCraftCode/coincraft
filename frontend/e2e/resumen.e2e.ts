import { expect, test, type Page, type TestInfo } from '@playwright/test';
import { crToday, makeUser, uniq, crAt } from './helpers';

const origin = (info: TestInfo) => new URL(info.project.use.baseURL!).origin;
async function post(page: Page, info: TestInfo, path: string, data: object) {
	const response = await page.request.post(path, { data, headers: { origin: origin(info) } });
	expect(response.ok(), await response.text()).toBe(true);
	return response.json();
}

async function setup(page: Page, info: TestInfo, suffix: string, currency = 'CRC') {
	await makeUser(page, uniq(`e2e-res-${suffix}-${info.project.name}@example.test`));
	const account = (await post(page, info, '/api/accounts', { name: `E2E ${currency}`, currency, type: 'bank', initial_balance: '0' })) as { id: string };
	const cat = (await post(page, info, '/api/categories', { name: 'E2E Food', kind: 'expense' })) as { id: string };
	const inc = (await post(page, info, '/api/categories', { name: 'E2E Pay', kind: 'income' })) as { id: string };
	const entry = (kind: 'expense' | 'income', amount: string, at = crAt('00:10')) =>
		post(page, info, '/api/entries', { kind, amount, account_id: account.id, category_id: kind === 'expense' ? cat.id : inc.id, occurred_at: at, idempotency_key: crypto.randomUUID() });
	return { entry };
}
const headline = (page: Page) => page.getByTestId('headline');

test('headline_left_and_over', async ({ page }, info) => {
	const { entry } = await setup(page, info, 'left');
	await entry('income', '5000');
	await entry('expense', '1000');
	await page.goto('/');
	await expect(headline(page)).toHaveText('₡4,000.00 available');
	await expect(headline(page)).toHaveClass(/text-inc/);
	await entry('expense', '6000');
	await page.reload();
	await expect(headline(page)).toHaveText('₡2,000.00 over');
	await expect(headline(page)).toHaveClass(/text-exp/);
});

test('empty_month', async ({ page }, info) => {
	await setup(page, info, 'empty');
	await page.goto('/');
	await expect(headline(page)).toHaveText('₡0.00 available');
	await expect(page.locator('[data-filled="true"]')).toHaveCount(0);
	await expect(page.locator('p:visible', { hasText: 'Nothing in this period.' }).first()).toBeVisible();
	await page.getByRole('button', { name: 'Income and expense river' }).click();
	await expect(page.getByRole('img', { name: /Income/ })).toBeVisible();
	expect(await page.content()).not.toContain('NaN');
});

test('zero_income_river', async ({ page }, info) => {
	const { entry } = await setup(page, info, 'zero');
	await entry('expense', '1000');
	await page.goto('/');
	await page.getByRole('button', { name: 'Income and expense river' }).click();
	const river = page.getByRole('img', { name: /Income/ });
	await expect(river).toContainText('From account balances');
	await expect(river).toContainText('₡1,000.00');
});

test('missing_rate_note', async ({ page }, info) => {
	const { entry } = await setup(page, info, 'rate', 'USD');
	await entry('expense', '10', '2001-02-10T10:00');
	await page.addInitScript(() => localStorage.setItem('pw.period', JSON.stringify({ month: '2001-02', from: null, to: null, excluded: [] })));
	await page.goto('/');
	await expect(page.getByText('1 entry without an exchange rate is not in the totals')).toBeVisible();
});

test('chart_switch_persists', async ({ page }, info) => {
	await setup(page, info, 'switch');
	await page.goto('/');
	const river = page.getByRole('button', { name: 'Income and expense river' });
	await river.click();
	await expect(river).toHaveAttribute('aria-pressed', 'true');
	await page.reload();
	await expect(river).toHaveAttribute('aria-pressed', 'true');
	await expect(page.getByRole('button', { name: 'Bars by day' })).toHaveAttribute('aria-pressed', 'false');
});

test('today_marker', async ({ page }, info) => {
	const { entry } = await setup(page, info, 'marker');
	await entry('expense', '500');
	await page.goto('/');
	await expect(page.locator('[data-today]')).toHaveCount(1);
	await expect(page.locator('[data-filled="true"]')).toHaveCount(1);
	const [y, m] = crToday().split('-').map(Number);
	const next = m === 12 ? `${y + 1}-01` : `${y}-${String(m + 1).padStart(2, '0')}`;
	await page.evaluate((month) => localStorage.setItem('pw.period', JSON.stringify({ month, from: null, to: null, excluded: [] })), next);
	await page.reload();
	await expect(page.locator('[data-filled="false"]').first()).toBeAttached();
	await expect(page.locator('[data-today]')).toHaveCount(0);
	await expect(page.locator('[data-filled="true"]')).toHaveCount(0);
});

test('summary_error_shows_retry', async ({ page }, info) => {
	const { entry } = await setup(page, info, 'fail');
	await entry('income', '100');
	// A request error on a reachable server lets this exercise manual retry.
	await page.route(/\/api\/summary/, (r) => r.fulfill({ status: 422, json: { code: 'invalid_range' } }));
	await page.goto('/');
	await expect(page.getByRole('button', { name: 'Retry' })).toBeVisible();
	await expect(page.getByText('Loading…')).toHaveCount(0);
	await page.unroute(/\/api\/summary/);
	await page.getByRole('button', { name: 'Retry' }).click();
	await expect(headline(page)).toHaveText('₡100.00 available');
});

test('headline_one_line_and_today_chip', async ({ page }, info) => {
	const { entry } = await setup(page, info, 'wide');
	await entry('income', '1234567');
	await page.goto('/');
	await expect(headline(page)).toHaveText('₡1,234,567.00 available');
	expect((await headline(page).boundingBox())!.height).toBeLessThan(50);
	await expect(page.getByRole('main').getByText(/^Today · /)).toBeVisible();
});

test('desktop_list_panel_vs_phone_latest', async ({ page }, info) => {
	const { entry } = await setup(page, info, 'panel');
	await entry('expense', '500');
	await page.goto('/');
	if (info.project.name === 'desktop') {
		await expect(page.getByRole('tab', { name: 'By date' })).toBeVisible();
		await expect(page.getByRole('tab', { name: 'By category' })).toBeVisible();
		await expect(page.getByRole('heading', { name: 'Latest movements' })).toBeHidden();
	} else {
		await expect(page.getByRole('heading', { name: 'Latest movements' })).toBeVisible();
		await expect(page.getByRole('tab')).toHaveCount(0);
	}
	await page.getByRole('button', { name: /E2E Food/ }).first().click();
	await expect(page.getByRole('dialog')).toBeVisible();
});

test('phone_recent_error_has_retry', async ({ page }, info) => {
	test.skip(info.project.name !== 'mobile', 'the latest-5 list is the phone layout');
	const { entry } = await setup(page, info, 'recent');
	await entry('expense', '500');
	await page.route(/\/api\/entries/, (r) => r.abort());
	await page.goto('/');
	await expect(page.getByRole('heading', { name: 'Latest movements' })).toBeVisible();
	await expect(page.getByRole('button', { name: 'Retry' })).toBeVisible();
	await expect(page.getByText('Nothing in this period.')).toHaveCount(0);
	await page.unroute(/\/api\/entries/);
	await page.getByRole('button', { name: 'Retry' }).click();
	await expect(page.getByRole('button', { name: /E2E Food/ })).toBeVisible();
});

test('day_chart_tooltip_and_income_only_bar', async ({ page }, info) => {
	const { entry } = await setup(page, info, 'daychart');
	await entry('expense', '1000');
	await entry('income', '5000');
	await page.goto('/');
	const day = page.locator('[data-today]');
	await expect(day).toHaveAttribute('aria-label', /expenses ₡1,000\.00, income ₡5,000\.00/);
	await expect(day.getByTestId('bar').and(page.locator('[data-kind="inc"]'))).toHaveAttribute('data-filled', 'true');
	await day.focus();
	const tip = page.getByRole('status').filter({ hasText: 'Net' });
	await expect(tip).toContainText('Expenses');
	await expect(tip).toContainText('₡1,000.00');
	await expect(tip).toContainText('₡5,000.00');
	await expect(tip).toContainText('+₡4,000.00');
	if (crToday().endsWith('-01')) {
		await day.press('ArrowRight'); // day 2 is in the future: "no data" instead of the Net row
		await expect(page.getByRole('status').filter({ hasText: 'no data' })).toBeVisible();
	} else {
		await day.press('ArrowLeft'); // the previous day of the month has no entries
		await expect(tip).not.toContainText('₡5,000.00');
	}
	await day.hover();
	await expect(tip).toContainText('₡5,000.00');
});

test('day_with_only_income_has_green_bar_only', async ({ page }, info) => {
	const { entry } = await setup(page, info, 'incday');
	await entry('income', '5000');
	await page.goto('/');
	const day = page.locator('[data-today]');
	await expect(day.locator('[data-kind="inc"]')).toHaveAttribute('data-filled', 'true');
	await expect(day.locator('[data-kind="exp"]')).toHaveAttribute('data-filled', 'false');
});
