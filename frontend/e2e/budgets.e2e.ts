import { expect, test, type Page, type TestInfo } from '@playwright/test';
import { crToday, makeUser, uniq, crAt } from './helpers';

const origin = (info: TestInfo) => new URL(info.project.use.baseURL!).origin;
const currentMonth = () => crToday().slice(0, 7);
const month = (delta: number) => {
	const date = new Date(`${currentMonth()}-01T12:00:00Z`);
	date.setUTCMonth(date.getUTCMonth() + delta);
	return date.toISOString().slice(0, 7);
};
const dateIn = (value: string) => `${value}-10`;
const difference = (limit: string, spent: string) => {
	const cents = (value: string) => {
		const [whole, fraction = ''] = value.split('.');
		return BigInt(whole) * 100n + BigInt(fraction.padEnd(2, '0'));
	};
	const value = cents(limit) - cents(spent);
	return `${value / 100n}.${(value % 100n).toString().padStart(2, '0')}`;
};

async function post(page: Page, info: TestInfo, path: string, data: object) {
	const response = await page.request.post(path, { data, headers: { origin: origin(info) } });
	expect(response.ok(), await response.text()).toBe(true);
	return response.json();
}

async function setup(page: Page, info: TestInfo, suffix: string) {
	await makeUser(page, uniq(`e2e-budget-${suffix}-${info.project.name}@example.test`));
	const account = (await post(page, info, '/api/accounts', { name: 'E2E budget account', currency: 'CRC', type: 'bank', initial_balance: '0' })) as { id: string };
	const category = async (name: string) => (await post(page, info, '/api/categories', { name, kind: 'expense' })) as { id: string };
	const entry = (categoryId: string, amount: string, when = crToday()) =>
		post(page, info, '/api/entries', { kind: 'expense', amount, account_id: account.id, category_id: categoryId, occurred_at: crAt('10:00', when), idempotency_key: crypto.randomUUID() });
	const budget = (name: string, categoryId: string, limit: string, extra: object = {}) =>
		post(page, info, '/api/budgets', { name, category_id: categoryId, limit, ...extra }) as Promise<{ id: string }>;
	return { account, category, entry, budget };
}

async function noHorizontalScroll(page: Page) {
	const [scrollWidth, innerWidth] = await page.evaluate(() => [document.documentElement.scrollWidth, window.innerWidth]);
	expect(scrollWidth).toBeLessThanOrEqual(innerWidth);
}

async function previousMonth(page: Page, info: TestInfo) {
	if (info.project.name === 'mobile') {
		await page.getByRole('button', { name: 'Period and accounts' }).click();
		const panel = page.getByRole('dialog');
		await panel.getByRole('button', { name: 'Previous month' }).click();
		await panel.getByRole('button', { name: 'Close panel' }).click();
		return;
	}
	await page.getByRole('button', { name: 'Previous period' }).click();
}

async function nextMonth(page: Page, info: TestInfo) {
	if (info.project.name === 'mobile') {
		await page.getByRole('button', { name: 'Period and accounts' }).click();
		const panel = page.getByRole('dialog');
		await panel.getByRole('button', { name: 'Next month' }).click();
		await panel.getByRole('button', { name: 'Close panel' }).click();
		return;
	}
	await page.getByRole('button', { name: 'Next period' }).click();
}

test('create_budget_with_hint', async ({ page }, info) => {
	const { account, category, entry } = await setup(page, info, 'hint');
	const food = await category('E2E food');
	await entry(food.id, '100.00', dateIn(month(-1)));
	await entry(food.id, '200.00', dateIn(month(-2)));
	await category('E2E no history');
	await page.goto('/budgets');
	await page.getByRole('button', { name: 'New budget' }).click();
	await page.getByLabel('Name').fill('E2E food');
	await page.getByLabel('Category').selectOption({ label: 'E2E food' });
	await expect(page.getByText(/Median.*mean/)).toBeVisible();
	await page.getByLabel('Category').selectOption({ label: 'E2E no history' });
	await expect(page.getByText(/No history|Sin historial/)).toBeVisible();
	await page.getByLabel('Category').selectOption({ label: 'E2E food' });
	await page.getByLabel('Monthly limit').fill('1000.00');
	await page.getByRole('group', { name: 'Accounts' }).getByRole('checkbox', { name: 'All accounts' }).uncheck();
	await page.getByLabel('E2E budget account').check();
	const saved = page.waitForRequest((request) => request.method() === 'POST' && request.url().includes('/api/budgets'));
	await page.getByRole('button', { name: 'Save' }).click();
	expect((await saved).postDataJSON()).toMatchObject({ account_ids: [account.id] });
	await expect(page.getByRole('button', { name: /E2E food/ })).toBeVisible();
});

test('status_text_warn_over', async ({ page }, info) => {
	const { category, entry, budget } = await setup(page, info, 'status');
	const warn = await category('E2E warn');
	const over = await category('E2E over');
	await budget('E2E warn', warn.id, '100.00');
	await budget('E2E over', over.id, '100.00');
	await entry(warn.id, '90.00');
	await entry(over.id, '110.00');
	await page.goto('/budgets');
	await expect(page.getByRole('button', { name: 'E2E warn' })).toContainText('Remaining ₡10.00');
	await expect(page.getByRole('button', { name: 'E2E over' })).toContainText('Over by ₡10.00');
	await page.getByRole('button', { name: 'E2E over' }).click();
	await expect(page.locator('[data-testid="bar"][data-filled="true"]')).not.toHaveCount(0);
});

test('carry_to_next_month', async ({ page }, info) => {
	const { category, entry, budget } = await setup(page, info, 'carry');
	const food = await category('E2E carry');
	const previous = month(-1);
	const limit = '100.00';
	const spent = '25.00';
	const carry = difference(limit, spent);
	await budget('E2E carry', food.id, limit, { carry: true, start_month: previous });
	await entry(food.id, spent, dateIn(previous));
	await page.goto('/budgets');
	await previousMonth(page, info);
	await page.getByRole('button', { name: 'E2E carry' }).click();
	await expect(page.getByRole('heading', { name: 'History' }).locator('..')).toContainText('₡25.00 / ₡100.00');
	await nextMonth(page, info);
	await page.getByRole('button', { name: 'E2E carry' }).click();
	await expect(page.getByText('Carry from previous month')).toBeVisible();
	await expect(page.getByText(`₡${carry}`, { exact: true })).toBeVisible();
});

test('edit_limit_keeps_past_month', async ({ page }, info) => {
	const { category, entry, budget } = await setup(page, info, 'edit');
	const food = await category('E2E edit');
	const previous = month(-1);
	const created = await budget('E2E edit', food.id, '100.00', { start_month: previous });
	await entry(food.id, '25.00', dateIn(previous));
	await page.goto('/budgets');
	await page.getByRole('button', { name: 'E2E edit' }).click();
	await page.getByRole('button', { name: 'Edit budget' }).click();
	await page.getByLabel('Monthly limit').fill('200.00');
	await page.getByRole('button', { name: 'Save' }).click();
	const response = await page.request.get(`/api/budgets/${created.id}?month=${currentMonth()}`, { headers: { origin: origin(info) } });
	expect(response.ok(), await response.text()).toBe(true);
	const history = (await response.json() as { history: { month: string; limit: string; spent: string }[] }).history;
	expect(history.find((item) => item.month === previous)).toMatchObject({ limit: '100.00', spent: '25.00' });
});

test('budgets_390_no_hscroll', async ({ page }, info) => {
	const { category, entry, budget } = await setup(page, info, 'mobile');
	const food = await category('E2E mobile');
	await budget('E2E mobile', food.id, '100.00');
	await entry(food.id, '10.00');
	await page.goto('/budgets');
	await expect(page.getByRole('button', { name: 'E2E mobile' })).toBeVisible();
	await noHorizontalScroll(page);
	await page.getByRole('button', { name: 'New budget' }).click();
	await noHorizontalScroll(page);
	await page.getByRole('button', { name: 'Back to budgets' }).click();
	await page.getByRole('button', { name: 'E2E mobile' }).click();
	await noHorizontalScroll(page);
});
