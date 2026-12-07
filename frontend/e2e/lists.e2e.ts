import { expect, test, type Page, type TestInfo } from '@playwright/test';
import { crToday, makeUser, uniq, crAt, pastDay } from './helpers';

const origin = (info: TestInfo) => new URL(info.project.use.baseURL!).origin;
const money = (amount: string, currency: string) =>
	new Intl.NumberFormat('en-US', { style: 'currency', currencyDisplay: 'narrowSymbol', currency, minimumFractionDigits: 2, maximumFractionDigits: 2 }).format(amount as unknown as number);

async function call(page: Page, info: TestInfo, method: 'post' | 'patch', path: string, data: object) {
	const response = await page.request[method](path, { data, headers: { origin: origin(info) } });
	expect(response.ok(), await response.text()).toBe(true);
	return response.json();
}
const post = (page: Page, info: TestInfo, path: string, data: object) => call(page, info, 'post', path, data);

async function setup(page: Page, info: TestInfo, suffix: string, currency = 'CRC') {
	await makeUser(page, uniq(`e2e-list-${suffix}-${info.project.name}@example.test`));
	const account = (await post(page, info, '/api/accounts', { name: `E2E ${currency}`, currency, type: 'bank', initial_balance: '0' })) as { id: string };
	const category = async (name: string, kind = 'expense') => (await post(page, info, '/api/categories', { name, kind })) as { id: string };
	const entry = (kind: 'expense' | 'income', category_id: string, amount: string, occurred_at: string, extra: object = {}) =>
		post(page, info, '/api/entries', { kind, amount, account_id: account.id, category_id, occurred_at, idempotency_key: crypto.randomUUID(), ...extra }) as Promise<{ id: string }>;
	return { account, category, entry };
}
const panel = (page: Page) => page.getByRole('tabpanel');

test('known_time_first', async ({ page }, info) => {
	const { category, entry } = await setup(page, info, 'order');
	const food = (await category('E2E Food')).id;
	const day = pastDay('00:19');
	await entry('expense', food, '3', `${day}T00:08`, { description: 'E2E morning' });
	await entry('expense', food, '4', `${day}T00:00`, { description: 'E2E unknown', time_known: false });
	await entry('expense', food, '5', `${day}T00:19`, { description: 'E2E evening' });
	await page.goto('/expenses');
	const rows = panel(page).getByRole('button');
	await expect(rows).toHaveCount(3);
	await expect(rows.nth(0)).toContainText('E2E evening');
	await expect(rows.nth(1)).toContainText('E2E morning');
	await expect(rows.nth(2)).toContainText('E2E unknown');
});

test('late_evening_local_day', async ({ page }, info) => {
	const { category, entry } = await setup(page, info, 'late');
	const food = (await category('E2E Food')).id;
	await entry('expense', food, '7', '2026-10-31T23:30', { description: 'E2E late' });
	const view = (month: string) => page.addInitScript((m) => localStorage.setItem('pw.period', JSON.stringify({ month: m, from: null, to: null, excluded: [] })), month);
	await view('2026-10');
	await page.goto('/expenses');
	await expect(page.getByRole('heading', { level: 2 })).toContainText(/31/);
	await expect(page.getByRole('button', { name: /E2E late/ })).toContainText('23:30');
	await page.evaluate(() => localStorage.setItem('pw.period', JSON.stringify({ month: '2026-11', from: null, to: null, excluded: [] })));
	await page.reload();
	await expect(page.getByRole('button', { name: /E2E late/ })).toHaveCount(0);
});

test('day_total_from_summary', async ({ page }, info) => {
	const { category, entry } = await setup(page, info, 'total');
	const food = (await category('E2E Food')).id;
	const day = pastDay('00:19');
	await entry('expense', food, '1250.5', `${day}T00:09`);
	await entry('expense', food, '10', `${day}T00:10`);
	await page.goto('/expenses');
	const summary = (await (await page.request.get(`/api/summary?month=${day.slice(0, 7)}`)).json()) as { days: { date: string; expenses: string }[] };
	const expected = summary.days.find((d) => d.date === day)!.expenses;
	await expect(page.getByRole('heading', { level: 2 }).first()).toContainText(money(expected, 'CRC'));
	expect(expected).toBe('1260.50');
});

test('search_filters', async ({ page }, info) => {
	const { category, entry } = await setup(page, info, 'search');
	const food = (await category('E2E Food')).id;
	const other = (await category('E2E Other')).id;
	const tag = (await post(page, info, '/api/tags', { name: 'café' })) as { id: string };
	const day = pastDay('00:19');
	await entry('expense', food, '1', `${day}T00:09`, { description: 'E2E plain' });
	await entry('expense', other, '2', `${day}T00:10`, { description: 'E2E tagged', tag_ids: [tag.id] });
	await entry('expense', other, '3', `${day}T00:11`, { description: 'Café con Ana' });
	await page.goto('/expenses');
	await expect(panel(page).getByRole('button')).toHaveCount(3);
	await page.getByRole('button', { name: 'Search', exact: true }).click();
	await page.getByRole('searchbox', { name: 'Search entries' }).fill('café');
	await expect(panel(page).getByRole('button')).toHaveCount(2);
	await expect(panel(page).getByRole('button', { name: /E2E plain/ })).toHaveCount(0);
	await page.getByRole('searchbox', { name: 'Search entries' }).fill('zzz');
	await expect(page.getByText('No results for «zzz»')).toBeVisible();
	await page.getByRole('searchbox', { name: 'Search entries' }).fill('');
	await expect(panel(page).getByRole('button')).toHaveCount(3);
});

test('by_category_expand', async ({ page }, info) => {
	const { category, entry } = await setup(page, info, 'bycat');
	const small = (await category('E2E Small')).id;
	const big = (await category('E2E Big')).id;
	const day = pastDay('00:19');
	await entry('expense', small, '10', `${day}T00:09`, { description: 'E2E small one' });
	await entry('expense', big, '500', `${day}T00:10`, { description: 'E2E big one' });
	await page.goto('/expenses');
	await page.getByRole('tab', { name: 'By category' }).click();
	const cats = panel(page).getByRole('button', { expanded: false });
	await expect(cats).toHaveCount(2);
	await expect(cats.nth(0)).toContainText('E2E Big');
	await expect(cats.nth(1)).toContainText('E2E Small');
	await expect(page.getByText('E2E big one')).toHaveCount(0);
	await cats.nth(0).click();
	await expect(page.getByText('E2E big one')).toBeVisible();
	await expect(page.getByText('E2E small one')).toHaveCount(0);
});

test('foreign_shows_main', async ({ page }, info) => {
	const baseURL = info.project.use.baseURL!;
	const user = uniq(`e2e-list-fx-${info.project.name}@example.test`);
	await makeUser(page, user);
	const login = (email: string) => page.request.post('/api/auth/login', { data: { email, password: process.env.E2E_ADMIN_PASSWORD }, headers: { origin: origin(info) } });
	await login('e2e-admin@example.test');
	await page.request.put(`/api/admin/fx/rates/${crToday()}`, { data: { buy: '500', sell: '510' }, headers: { origin: new URL(baseURL).origin } });
	await login(user);
	const account = (await post(page, info, '/api/accounts', { name: 'E2E USD', currency: 'USD', type: 'bank', initial_balance: '0' })) as { id: string };
	const food = (await post(page, info, '/api/categories', { name: 'E2E Food', kind: 'expense' })) as { id: string };
	await post(page, info, '/api/entries', { kind: 'expense', amount: '10', account_id: account.id, category_id: food.id, occurred_at: crAt('00:10'), description: 'E2E dollars', idempotency_key: crypto.randomUUID() });
	await page.goto('/expenses');
	const row = page.getByRole('button', { name: /E2E dollars/ });
	await expect(row).toContainText(money('10', 'USD'));
	await expect(row).toContainText(`≈ ${money('5100', 'CRC')}`);
});

test('review_marker', async ({ page }, info) => {
	const { category, entry } = await setup(page, info, 'review');
	const food = (await category('E2E Food')).id;
	const day = pastDay('00:19');
	const guessed = await entry('expense', food, '1', `${day}T00:09`, { description: 'E2E guessed' });
	const unreviewed = await entry('expense', food, '2', `${day}T00:10`, { description: 'E2E unreviewed' });
	await call(page, info, 'patch', `/api/entries/${guessed.id}`, { review_state: 'guessed' });
	await call(page, info, 'patch', `/api/entries/${unreviewed.id}`, { review_state: 'unreviewed' });
	await page.goto('/expenses');
	await expect(page.getByRole('button', { name: /E2E guessed/ })).toContainText('Suggested');
	await expect(page.getByRole('button', { name: /E2E unreviewed/ })).toContainText('To review');
});

test('donut_desktop_only', async ({ page }, info) => {
	const { category, entry } = await setup(page, info, 'donut');
	const food = (await category('E2E Food')).id;
	await entry('expense', food, '9', crAt('00:09'), { description: 'E2E donut' });
	await page.goto('/expenses');
	await expect(page.getByRole('button', { name: /E2E donut/ })).toBeVisible();
	const donut = page.getByRole('img', { name: /Expenses by category: E2E Food 100%/ });
	if (info.project.name === 'desktop') await expect(donut).toBeVisible();
	else await expect(donut).toHaveCount(0);
});

test('incomes_and_all_movements_lists', async ({ page }, info) => {
	const { category, entry } = await setup(page, info, 'income');
	const pay = (await category('E2E Pay', 'income')).id;
	const food = (await category('E2E Food')).id;
	await entry('income', pay, '900', crAt('00:09'), { description: 'E2E salary' });
	await entry('expense', food, '15', crAt('00:10'), { description: 'E2E lunch' });
	await page.goto('/incomes');
	await expect(page.getByRole('button', { name: /E2E salary/ })).toContainText(money('900', 'CRC'));
	await page.goto('/entries');
	await expect(page.getByRole('heading', { name: 'All movements', exact: true })).toBeVisible();
	await expect(page.getByRole('button', { name: /E2E salary/ })).toBeVisible();
	await expect(page.getByRole('button', { name: /E2E lunch/ })).toBeVisible();
});

test('search_ignores_accents', async ({ page }, info) => {
	const { category, entry } = await setup(page, info, 'accent');
	const food = (await category('E2E Food')).id;
	await entry('expense', food, '1', crAt('00:09'), { description: 'Café con Ana' });
	await entry('expense', food, '2', crAt('00:10'), { description: 'E2E other' });
	await page.goto('/expenses');
	await page.getByRole('button', { name: 'Search', exact: true }).click();
	await page.getByRole('searchbox', { name: 'Search entries' }).fill('CAFE');
	await expect(panel(page).getByRole('button')).toHaveCount(1);
	await expect(panel(page).getByRole('button', { name: /Café con Ana/ })).toBeVisible();
});

test('transfer_listed_and_editable', async ({ page }, info) => {
	const { account, category, entry } = await setup(page, info, 'transfer');
	const other = (await post(page, info, '/api/accounts', { name: 'E2E Other', currency: 'CRC', type: 'bank', initial_balance: '0' })) as { id: string };
	const food = (await category('E2E Food')).id;
	await entry('expense', food, '100', crAt('00:09'), { description: 'E2E plain' });
	const moved = (await post(page, info, '/api/transfers', { from_account: account.id, to_account: other.id, amount: '700', occurred_at: crAt('00:10'), description: 'E2E move', idempotency_key: crypto.randomUUID() })) as { out: { id: string }; in: { id: string } };
	await page.goto('/expenses');
	const row = page.getByRole('button', { name: /E2E CRC ⇄ E2E Other/ });
	await expect(row).toContainText(money('700', 'CRC'));
	// The day total is the summary's: the transfer is not an expense.
	await expect(page.getByRole('heading', { level: 2 }).first()).toContainText(money('100', 'CRC'));
	await row.click();
	const dialog = page.getByRole('dialog', { name: 'Edit transfer' });
	await dialog.getByLabel('Amount', { exact: true }).fill('900');
	await dialog.getByRole('button', { name: 'Save' }).click();
	await expect(dialog).toHaveCount(0);
	await expect(row).toContainText(money('900', 'CRC'));
	const legs = (await (await page.request.get(`/api/entries?month=${crToday().slice(0, 7)}`)).json()) as { id: string; amount: string }[];
	expect([moved.out.id, moved.in.id].map((id) => legs.find((l) => l.id === id)!.amount).sort()).toEqual(['-900.0000', '900.0000']);
	await page.goto('/incomes');
	await expect(page.getByRole('button', { name: /E2E CRC ⇄ E2E Other/ })).toContainText(money('900', 'CRC'));
});

test('transfer_edit_normalises_comma_amount', async ({ page }, info) => {
	const { account } = await setup(page, info, 'dec');
	const other = (await post(page, info, '/api/accounts', { name: 'E2E Other', currency: 'CRC', type: 'bank', initial_balance: '0' })) as { id: string };
	const moved = (await post(page, info, '/api/transfers', { from_account: account.id, to_account: other.id, amount: '10.1234', occurred_at: crAt('00:10'), description: 'E2E move', idempotency_key: crypto.randomUUID() })) as { out: { id: string }; in: { id: string } };
	await page.goto('/expenses');
	await page.getByRole('button', { name: /E2E CRC ⇄ E2E Other/ }).click();
	const dialog = page.getByRole('dialog', { name: 'Edit transfer' });
	await expect(dialog.getByLabel('Amount', { exact: true })).toHaveValue('10.1234');
	await dialog.getByLabel('Amount', { exact: true }).fill(' 12,5 ');
	await dialog.getByLabel('Description').fill('E2E renamed');
	await dialog.getByRole('button', { name: 'Save' }).click();
	await expect(dialog).toHaveCount(0);
	const legs = (await (await page.request.get(`/api/entries?month=${crToday().slice(0, 7)}`)).json()) as { id: string; amount: string; description: string }[];
	const mine = [moved.out.id, moved.in.id].map((id) => legs.find((l) => l.id === id)!);
	expect(mine.map((l) => l.amount).sort()).toEqual(['-12.5000', '12.5000']);
	expect(mine.map((l) => l.description)).toEqual(['E2E renamed', 'E2E renamed']);
});

test('transfer_edit_keeps_four_decimals', async ({ page }, info) => {
	const { account } = await setup(page, info, 'dec2');
	const other = (await post(page, info, '/api/accounts', { name: 'E2E Other', currency: 'CRC', type: 'bank', initial_balance: '0' })) as { id: string };
	const moved = (await post(page, info, '/api/transfers', { from_account: account.id, to_account: other.id, amount: '10.1234', occurred_at: crAt('00:10'), description: 'E2E move', idempotency_key: crypto.randomUUID() })) as { out: { id: string }; in: { id: string } };
	await page.goto('/expenses');
	await page.getByRole('button', { name: /E2E CRC ⇄ E2E Other/ }).click();
	const dialog = page.getByRole('dialog', { name: 'Edit transfer' });
	await expect(dialog.getByLabel('Amount', { exact: true })).toHaveValue('10.1234');
	await dialog.getByLabel('Description').fill('E2E renamed');
	await dialog.getByRole('button', { name: 'Save' }).click();
	await expect(dialog).toHaveCount(0);
	const legs = (await (await page.request.get(`/api/entries?month=${crToday().slice(0, 7)}`)).json()) as { id: string; amount: string; description: string }[];
	const mine = [moved.out.id, moved.in.id].map((id) => legs.find((l) => l.id === id)!);
	expect(mine.map((l) => l.amount).sort()).toEqual(['-10.1234', '10.1234']);
	expect(mine.map((l) => l.description)).toEqual(['E2E renamed', 'E2E renamed']);
});

test('view_only_entry_shows_notice_and_category', async ({ page }, info) => {
	const owner = await makeUser(page, uniq(`e2e-list-vo-owner-${info.project.name}@example.test`));
	const other = await makeUser(page, uniq(`e2e-list-vo-other-${info.project.name}@example.test`));
	await page.request.post('/api/auth/login', { data: owner, headers: { origin: origin(info) } });
	const account = (await post(page, info, '/api/accounts', { name: 'E2E Shared', currency: 'CRC', type: 'bank', initial_balance: '0' })) as { id: string };
	const food = (await post(page, info, '/api/categories', { name: 'E2E Food', kind: 'expense' })) as { id: string };
	await post(page, info, '/api/entries', { kind: 'expense', amount: '5', account_id: account.id, category_id: food.id, occurred_at: crAt('00:10'), description: 'E2E view', idempotency_key: crypto.randomUUID() });
	const res = await page.request.put(`/api/accounts/${account.id}/shares`, { data: { email: other.email, permission: 'view' }, headers: { origin: origin(info) } });
	expect(res.ok()).toBe(true);
	await page.request.post('/api/auth/login', { data: other, headers: { origin: origin(info) } });
	await page.goto('/expenses');
	await page.getByRole('button', { name: /E2E view/ }).click();
	const dialog = page.getByRole('dialog', { name: 'Edit entry' });
	await expect(dialog.getByText('Read-only: account shared with you without edit permission')).toBeVisible();
	await expect(dialog.getByText(/^E2E Food · e2e-list-vo-owner/)).toBeVisible();
});
