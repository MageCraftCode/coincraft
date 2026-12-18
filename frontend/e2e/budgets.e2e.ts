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
	await expect(page.getByRole('article', { name: 'E2E food' })).toBeVisible();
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
	await expect(page.getByRole('article', { name: 'E2E warn' })).toContainText('Remaining ₡10.00');
	await expect(page.getByRole('article', { name: 'E2E over' })).toContainText('Over by ₡10.00');
	await page.getByRole('article', { name: 'E2E over' }).getByRole('button', { name: 'Show 1 expense' }).click();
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
	const card = page.getByRole('article', { name: 'E2E carry' });
	await expect(card).toContainText('₡25.00 · 25 %');
	await card.getByRole('button', { name: 'Show 1 expense' }).click();
	await expect(card.getByRole('heading', { name: 'History' }).locator('..')).toContainText('₡25.00 / ₡100.00');
	await nextMonth(page, info);
	await expect(card).toContainText(`+ ₡${carry} carried`);
	// no expenses this month: the history is still reachable
	await card.getByRole('button', { name: 'Show history' }).click();
	await expect(card.getByRole('heading', { name: 'History' }).locator('..')).toContainText('₡25.00 / ₡100.00');
	await expect(card.getByRole('heading', { name: 'Daily spending' })).toBeVisible();
	await page.getByRole('button', { name: 'Edit E2E carry' }).click();
	await expect(page.getByText('Carry from previous month')).toBeVisible();
	await page.getByLabel('Override carry').fill('10.00');
	await page.getByRole('button', { name: 'Save carry' }).click();
	await expect(card).toContainText('+ ₡10.00 carried');
});

test('edit_limit_keeps_past_month', async ({ page }, info) => {
	const { category, entry, budget } = await setup(page, info, 'edit');
	const food = await category('E2E edit');
	const previous = month(-1);
	const created = await budget('E2E edit', food.id, '100.00', { start_month: previous });
	await entry(food.id, '25.00', dateIn(previous));
	await page.goto('/budgets');
	await page.getByRole('button', { name: 'Edit E2E edit' }).click();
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
	await expect(page.getByRole('article', { name: 'E2E mobile' })).toBeVisible();
	await noHorizontalScroll(page);
	await page.getByRole('button', { name: 'New budget' }).click();
	await noHorizontalScroll(page);
	await page.getByRole('button', { name: 'Back to budgets' }).click();
	await page.getByRole('button', { name: 'Show 1 expense' }).click();
	await expect(page.getByRole('link', { name: /E2E mobile/ })).toBeVisible();
	await noHorizontalScroll(page);
});

test('expenses_open_in_place_and_link_to_the_entry', async ({ page }, info) => {
	const { category, entry, budget } = await setup(page, info, 'list');
	const food = await category('E2E list');
	const other = await category('E2E other');
	const idle = await category('E2E idle');
	await budget('E2E list', food.id, '1000.00', { start_month: month(-1) });
	await budget('E2E idle', idle.id, '100.00');
	for (let i = 1; i <= 12; i++) await entry(food.id, `${i}.00`);
	await entry(other.id, '999.00');
	const old = (await entry(food.id, '77.00', dateIn(month(-1)))) as { id: string };
	await page.goto('/budgets');
	const card = page.getByRole('article', { name: 'E2E list' });
	await expect(page.getByRole('article', { name: 'E2E idle' })).toContainText('No expenses this month');
	await expect(card.getByRole('link')).toHaveCount(0);
	await card.getByRole('button', { name: 'Show 12 expenses' }).click();
	await expect(card.getByRole('link')).toHaveCount(10);
	await card.getByRole('button', { name: 'Show the remaining 2 expenses' }).click();
	await expect(card.getByRole('link')).toHaveCount(12);
	await noHorizontalScroll(page);
	await card.getByRole('link').filter({ hasText: '₡12.00' }).click();
	await expect(page.getByRole('dialog', { name: 'Edit entry' }).getByLabel('Amount')).toHaveValue('12.00');
	// an entry outside the listed period opens too
	await page.goto(`/expenses?entry=${old.id}`);
	await expect(page.getByRole('dialog', { name: 'Edit entry' }).getByLabel('Amount')).toHaveValue('77.00');
});

test('expenses_failure_offers_retry', async ({ page }, info) => {
	const { category, entry, budget } = await setup(page, info, 'retry');
	const food = await category('E2E retry');
	await budget('E2E retry', food.id, '100.00');
	await entry(food.id, '10.00');
	await page.route('**/api/budgets/*/expenses*', (route) => route.abort(), { times: 1 });
	await page.goto('/budgets');
	await page.getByRole('button', { name: 'Show 1 expense' }).click();
	await expect(page.getByRole('alert')).toContainText('The expenses could not be loaded');
	await page.getByRole('button', { name: 'Retry', exact: true }).click();
	await expect(page.getByRole('article', { name: 'E2E retry' }).getByRole('link')).toHaveCount(1);
});

test('total_shows_excess_only_over_the_limit', async ({ page }, info) => {
	const { category, entry, budget } = await setup(page, info, 'total');
	const food = await category('E2E food');
	const fun = await category('E2E fun');
	await budget('E2E food', food.id, '100.00');
	await budget('E2E fun', fun.id, '100.00');
	await entry(food.id, '150.00');
	await page.goto('/budgets');
	const total = page.getByTestId('budgets-total');
	await expect(total).toContainText('spent of ₡200.00 available');
	await expect(total).toContainText('Remaining ₡50.00');
	await expect(total).not.toContainText('Excess');
	await entry(fun.id, '80.00');
	await page.reload();
	await expect(total).toContainText('Over by ₡30.00');
	await expect(total).toContainText('Excess ₡30.00');
	await noHorizontalScroll(page);
});

test('delete_from_the_edit_form', async ({ page }, info) => {
	const { category, budget } = await setup(page, info, 'delete');
	const food = await category('E2E delete');
	await budget('E2E delete', food.id, '100.00');
	await page.goto('/budgets');
	await page.getByRole('button', { name: 'Edit E2E delete' }).click();
	page.once('dialog', (dialog) => void dialog.accept());
	await page.getByRole('button', { name: 'Delete' }).click();
	await expect(page.getByText('No budgets yet.')).toBeVisible();
});

test('share_view_and_revoke', async ({ page }, info) => {
	const owner = await makeUser(page, uniq(`e2e-bshare-owner-${info.project.name}@example.test`));
	const other = await makeUser(page, uniq(`e2e-bshare-other-${info.project.name}@example.test`));
	const login = async (user: { email: string; password: string }) => {
		const response = await page.request.post('/api/auth/login', { data: user, headers: { origin: origin(info) } });
		expect(response.ok(), await response.text()).toBe(true);
	};
	await login(owner);
	const account = (await post(page, info, '/api/accounts', { name: 'E2E private', currency: 'CRC', type: 'bank', initial_balance: '0' })) as { id: string };
	const food = (await post(page, info, '/api/categories', { name: 'E2E shared food', kind: 'expense' })) as { id: string };
	await post(page, info, '/api/entries', { kind: 'expense', amount: '40.00', account_id: account.id, category_id: food.id, occurred_at: crAt('10:00', crToday()), idempotency_key: crypto.randomUUID() });
	await post(page, info, '/api/budgets', { name: 'E2E shared budget', category_id: food.id, limit: '100.00' });

	await page.goto('/budgets');
	await page.getByRole('button', { name: 'Edit E2E shared budget' }).click();
	await expect(page.getByText('Whoever receives it will see the total spent')).toBeVisible();
	await page.getByLabel('Share with email').fill('nobody@example.test');
	await page.getByRole('button', { name: 'Add person' }).click();
	await expect(page.getByRole('alert')).toContainText('No active user has that email.');
	await page.getByLabel('Share with email').fill(other.email);
	await page.getByRole('button', { name: 'Add person' }).click();
	await expect(page.getByText(other.email)).toBeVisible();
	await noHorizontalScroll(page);

	await login(other);
	await page.goto('/budgets');
	const card = page.getByRole('article').filter({ hasText: 'E2E shared budget' });
	await expect(card).toContainText('Shared by');
	await expect(card).toContainText('₡40.00');
	await expect(card.getByRole('button', { name: /^Edit / })).toHaveCount(0);
	await expect(card).not.toContainText(owner.email.split('@')[0]);
	await card.getByRole('button', { name: 'Show 1 expense' }).click();
	await expect(card).toContainText('1 expense on accounts not shared with you');
	await expect(card).not.toContainText('E2E private');
	await noHorizontalScroll(page);

	await login(owner);
	await page.goto('/budgets');
	await page.getByRole('button', { name: 'Edit E2E shared budget' }).click();
	await page.getByRole('button', { name: `Remove ${other.email}` }).click();
	await expect(page.getByText('Not shared with anyone.')).toBeVisible();

	await login(other);
	await page.goto('/budgets');
	await expect(page.getByText('E2E shared budget')).toHaveCount(0);
});

test('share_recipient_leaves', async ({ page }, info) => {
	const owner = await makeUser(page, uniq(`e2e-bleave-owner-${info.project.name}@example.test`));
	const other = await makeUser(page, uniq(`e2e-bleave-other-${info.project.name}@example.test`));
	const login = async (user: { email: string; password: string }) => {
		const response = await page.request.post('/api/auth/login', { data: user, headers: { origin: origin(info) } });
		expect(response.ok(), await response.text()).toBe(true);
	};
	await login(owner);
	const food = (await post(page, info, '/api/categories', { name: 'E2E leave food', kind: 'expense' })) as { id: string };
	const created = (await post(page, info, '/api/budgets', { name: 'E2E leave budget', category_id: food.id, limit: '100.00' })) as { id: string };
	const put = await page.request.put(`/api/budgets/${created.id}/shares`, { data: { email: other.email }, headers: { origin: origin(info) } });
	expect(put.ok(), await put.text()).toBe(true);
	await login(other);
	await page.goto('/budgets');
	const card = page.getByRole('article').filter({ hasText: 'E2E leave budget' });
	page.once('dialog', (dialog) => void dialog.accept());
	await card.getByRole('button', { name: 'Stop receiving E2E leave budget' }).click();
	await expect(page.getByText('E2E leave budget')).toHaveCount(0);
});

const longMonth = (value: string) => new Date(`${value}-01T12:00:00Z`).toLocaleDateString('en-US', { month: 'long', year: 'numeric', timeZone: 'UTC' });

async function chooseMonth(page: Page, value: string) {
	const cell = page.getByRole('checkbox', { name: longMonth(value) });
	if (!(await cell.isVisible())) await page.getByRole('button', { name: 'Next year' }).click();
	await cell.click();
	await expect(cell).toHaveAttribute('aria-checked', 'true');
}

test('existing_budget_form_opens_on_every_month', async ({ page }, info) => {
	const { category, budget } = await setup(page, info, 'every');
	const food = await category('E2E every');
	await budget('E2E every', food.id, '100.00');
	await page.goto('/budgets');
	await expect(page.getByRole('article', { name: 'E2E every' })).toContainText('Every month');
	await page.getByRole('button', { name: 'Edit E2E every' }).click();
	await expect(page.getByRole('radio', { name: /Every month/ })).toBeChecked();
	await expect(page.getByLabel('Monthly limit')).toHaveValue('100.00');
	await expect(page.getByLabel('Carry leftover')).not.toBeChecked();
	await noHorizontalScroll(page);
});

test('budget_for_chosen_months_shows_outside_until_its_month', async ({ page }, info) => {
	const { category } = await setup(page, info, 'months');
	await category('E2E quarterly');
	await page.goto('/budgets');
	await page.getByRole('button', { name: 'New budget' }).click();
	await page.getByLabel('Name').fill('E2E quarterly');
	await page.getByLabel('Category').selectOption({ label: 'E2E quarterly' });
	await page.getByRole('radio', { name: /Chosen months/ }).check();
	await expect(page.getByRole('checkbox', { name: /^Carry the leftover to the next chosen month/ })).not.toBeChecked();
	await page.getByLabel('Limit per chosen month').fill('90.00');
	await page.getByRole('button', { name: 'Save' }).click();
	await expect(page.getByRole('alert').filter({ hasText: 'Choose at least one month.' })).toBeVisible();
	await noHorizontalScroll(page);
	await chooseMonth(page, month(2));
	await chooseMonth(page, month(5));
	await expect(page.getByText('2 months chosen')).toBeVisible();
	await page.getByRole('button', { name: 'Save' }).click();
	const group = page.getByRole('button', { name: /Outside this month \(1\)/ });
	await expect(group).toHaveAttribute('aria-expanded', 'false');
	await expect(page.getByRole('article', { name: 'E2E quarterly' })).toBeHidden();
	await expect(page.getByTestId('budgets-total')).toContainText('1 budget outside this month does not count.');
	await group.click();
	const card = page.getByRole('article', { name: 'E2E quarterly' });
	await expect(card).toContainText('limit ₡90.00 per month');
	await expect(card).toContainText('Starts on');
	await noHorizontalScroll(page);
	// in its own month it is a normal card with that month's numbers
	await nextMonth(page, info);
	await nextMonth(page, info);
	await expect(page.getByRole('article', { name: 'E2E quarterly' })).toContainText('₡0.00 · 0 %');
});

test('budget_for_a_date_range_counts_by_dates_and_validates_them', async ({ page }, info) => {
	const { category, entry, budget } = await setup(page, info, 'range');
	const gifts = await category('E2E gifts');
	await budget('E2E season', gifts.id, '100.00', { period_kind: 'range', range_from: `${currentMonth()}-01`, range_to: crToday() });
	await entry(gifts.id, '25.00');
	await page.goto('/budgets');
	const season = page.getByRole('article', { name: 'E2E season' });
	await expect(season).toContainText('₡25.00 · 25 %');
	await expect(season).toContainText('limit ₡100.00 in total');
	await expect(page.getByTestId('budgets-total')).toContainText('₡25.00');
	await page.getByRole('button', { name: 'New budget' }).click();
	await page.getByLabel('Name').fill('E2E old range');
	await page.getByLabel('Category').selectOption({ label: 'E2E gifts' });
	// same category, overlapping dates: warns but does not block
	await page.getByRole('radio', { name: /Date range/ }).check();
	await expect(page.getByText('Another budget already counts the category E2E gifts in the same period.')).toBeVisible();
	await page.getByLabel('From').fill('2026-11-15');
	await page.getByLabel('To', { exact: true }).fill('2026-11-14');
	await page.getByLabel('Range limit (total)').fill('50.00');
	await expect(page.getByLabel('Carry leftover')).toHaveCount(0);
	await page.getByRole('button', { name: 'Save' }).click();
	await expect(page.getByRole('alert').filter({ hasText: 'The end date cannot be before the start date.' })).toBeVisible();
	await noHorizontalScroll(page);
	await page.getByLabel('To', { exact: true }).fill('2026-11-20');
	await expect(page.getByText('6 days · from 15/11/26 to 20/11/26, both included')).toBeVisible();
	await page.getByRole('button', { name: 'Save' }).click();
	await page.getByRole('button', { name: /Outside this month \(1\)/ }).click();
	const old = page.getByRole('article', { name: 'E2E old range' });
	await expect(old).toContainText('15/11/26 - 20/11/26');
	await expect(old).toContainText('Ended on 20/11/26');
	await expect(old).toContainText('Final total of the range');
	await expect(page.getByTestId('budgets-total')).toContainText('1 budget outside this month does not count.');
});
