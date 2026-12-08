import { expect, test, type Page, type TestInfo } from '@playwright/test';
import { crToday, makeUser, pastDay, typeAmount, uniq } from './helpers';

const origin = (info: TestInfo) => new URL(info.project.use.baseURL!).origin;
const call = async (page: Page, info: TestInfo, path: string, data: object) => {
	const response = await page.request.post(path, { data, headers: { origin: origin(info) } });
	expect(response.ok(), await response.text()).toBe(true);
	return response.json() as Promise<{ id: string }>;
};
// Mid-month day of the local month `delta` months away: never rolls over into a neighbour month.
const monthDay = (delta: number) => {
	const [year, month] = crToday().split('-').map(Number);
	return new Date(Date.UTC(year, month - 1 + delta, 15)).toISOString().slice(0, 10);
};
const label = (delta: number) => new Intl.DateTimeFormat('en-US', { month: 'short', year: '2-digit', timeZone: 'UTC' }).format(new Date(`${monthDay(delta)}T00:00:00Z`)).replace('.', '');
const planning = async (page: Page) => (await (await page.request.get('/api/planning')).json()) as { upcoming: { state: string; entry_id?: string }[] };

async function setup(page: Page, info: TestInfo, suffix: string) {
	await makeUser(page, uniq(`e2e-planning-${suffix}-${info.project.name}@example.test`));
	const account = await call(page, info, '/api/accounts', { name: 'E2E Planning', currency: 'CRC', type: 'bank', initial_balance: '0' });
	const category = await call(page, info, '/api/categories', { name: 'E2E Planning', kind: 'expense' });
	return { account, category };
}

test('repeat_monthly_creates_rule', async ({ page }, info) => {
	await setup(page, info, 'repeat');
	await page.goto('/expenses');
	await page.getByRole('button', { name: 'New entry' }).click();
	const form = page.getByRole('dialog', { name: 'New expense' });
	await typeAmount(form, '500');
	await form.getByRole('radio', { name: 'E2E Planning' }).click();
	await form.getByRole('button', { name: 'Show more' }).click();
	await form.getByLabel('Repeat', { exact: true }).check();
	await form.getByLabel('Frequency').selectOption('monthly');
	await form.getByLabel('Variable amount').check();
	await form.getByRole('button', { name: /^Save/ }).click();
	await expect(form).toBeHidden();
	const rules = await (await page.request.get('/api/rules')).json();
	expect(rules).toHaveLength(1);
	expect(rules[0]).toMatchObject({ freq: 'monthly', interval: 1, variable: true, kind: 'expense', amount: '500.00' });
});

test('planned_group_in_gastos', async ({ page }, info) => {
	test.skip(pastDay('23:58') === crToday(), 'a 23:59 seed is not in the future in the last minute of the day');
	const { account, category } = await setup(page, info, 'planned');
	await call(page, info, '/api/entries', { kind: 'expense', amount: '10', account_id: account.id, category_id: category.id, occurred_at: `${crToday()}T23:59`, description: 'E2E planned', idempotency_key: crypto.randomUUID() });
	await page.goto('/expenses');
	const group = page.getByRole('button', { name: /Planned in/ });
	const row = page.getByRole('button', { name: /E2E Planning.*E2E planned/ });
	await expect(group).toHaveAttribute('aria-expanded', 'true');
	await expect(row).toBeVisible();
	await group.click();
	await expect(row).toBeHidden();
});

test('planning_shows_future_expense_and_balance', async ({ page }, info) => {
	const { account, category } = await setup(page, info, 'screen');
	const entry = (kind: string, amount: string, delta: number, description: string) => call(page, info, '/api/entries', { kind, amount, account_id: account.id, category_id: kind === 'expense' ? category.id : undefined, occurred_at: `${monthDay(delta)}T10:00`, description, idempotency_key: crypto.randomUUID() });
	await entry('income', '1000', -3, 'E2E past pay');
	await entry('expense', '300', 1, 'E2E future');
	await page.goto('/planning');
	const months = page.locator('[data-testid=planning-chart] [data-month]');
	await expect(months).toHaveCount(9);
	await expect(page.getByTestId('planning-range')).toHaveText(`${label(-3)} – ${label(5)}`);
	// Default view: the past month has a solid actual bar, the future one a dashed planned bar, one balance point per month, one "today" mark.
	await expect(months.first().locator('[data-series=actual]')).toHaveCount(1);
	await expect(months.nth(4).locator('[data-series=planned]')).toHaveCount(1);
	await expect(page.getByTestId('balance-point')).toHaveCount(9);
	await expect(page.getByTestId('balance-line')).toHaveAttribute('points', /^([\d.]+,[\d.]+ ){8}[\d.]+,[\d.]+$/);
	await expect(page.getByTestId('planning-today')).toHaveCount(1);
	await expect(page.getByText('E2E Planning', { exact: true })).toBeVisible(); // upcoming row, named by its category
	// Estimates: the past income feeds an estimated bar, the switch removes it.
	await expect(page.locator('[data-series=estimated]').first()).toBeVisible();
	await page.getByRole('switch', { name: 'Include estimates' }).uncheck();
	await expect(page.locator('[data-series=estimated]')).toHaveCount(0);
	await page.getByRole('switch', { name: 'Include estimates' }).check();
	await expect(page.locator('[data-series=estimated]').first()).toBeVisible();
	// Future only hides the past months.
	await page.getByRole('button', { name: 'Future only' }).click();
	await expect(months).toHaveCount(6);
	await expect(page.getByTestId('planning-range')).toHaveText(`${label(0)} – ${label(5)}`);
	await page.getByRole('button', { name: 'Actual + projection' }).click();
	await expect(months).toHaveCount(9);
	// The window slides up to 24 months ahead and stops there.
	const next = page.getByRole('button', { name: 'Next planning window' });
	while (await next.isEnabled()) await next.click();
	await expect(page.getByTestId('planning-range')).toHaveText(new RegExp(` – ${label(24)}$`));
	await expect(page.getByRole('button', { name: 'Previous planning window' })).toBeEnabled();
	const upcoming = page.getByRole('button', { name: /E2E Planning/ });
	await expect(upcoming).toHaveCount(0);
	// Reload the default window to open the entry in its own period.
	await page.reload();
	await upcoming.click();
	await expect(page.getByRole('dialog', { name: 'Edit entry' }).getByLabel('Amount')).toHaveValue('300.00');
});

test('confirm_variable_occurrence', async ({ page }, info) => {
	const { account, category } = await setup(page, info, 'confirm');
	// The job tick cannot be triggered from e2e, so the unreviewed state is set by hand. A rule's occurrence made earlier (the job only creates ones from the rule's creation on), left unreviewed as a variable one would be.
	const yesterday = new Date(Date.parse(`${crToday()}T12:00:00Z`) - 864e5).toISOString().slice(0, 10);
	const entry = await call(page, info, '/api/entries', { kind: 'expense', amount: '500', account_id: account.id, category_id: category.id, occurred_at: `${yesterday}T10:00`, idempotency_key: crypto.randomUUID(), repeat: { freq: 'monthly', variable: true } });
	const patched = await page.request.patch(`/api/entries/${entry.id}`, { data: { review_state: 'unreviewed' }, headers: { origin: origin(info) } });
	expect(patched.ok(), await patched.text()).toBe(true);
	expect((await planning(page)).upcoming.filter((u) => u.state === 'to_confirm')).toHaveLength(1);
	await page.goto('/planning');
	const confirm = page.getByRole('button', { name: 'Confirm E2E Planning' });
	await expect(confirm).toBeVisible();
	await confirm.click();
	await expect(confirm).toBeHidden();
	expect((await planning(page)).upcoming.filter((u) => u.state === 'to_confirm')).toHaveLength(0);
});

test('planning_390_no_hscroll', async ({ page }, info) => {
	await setup(page, info, 'scroll');
	await page.goto('/planning');
	await expect(page.getByTestId('planning-chart')).toBeVisible();
	expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
});

test('unhiding_after_a_slow_me_reloads_planning', async ({ page }, info) => {
	const { account } = await setup(page, info, 'slowme');
	const other = await call(page, info, '/api/accounts', { name: 'E2E Planning B', currency: 'CRC', type: 'bank', initial_balance: '0' });
	const rule = (acc: string, description: string) => call(page, info, '/api/rules', { account_id: acc, kind: 'expense', amount: '500', freq: 'monthly', interval: 1, variable: false, anchor: monthDay(1), description });
	await rule(account.id, 'E2E plan A');
	await rule(other.id, 'E2E plan B');
	const hide = await page.request.patch('/api/me', { data: { hidden_accounts: [other.id] }, headers: { origin: origin(info) } });
	expect(hide.ok()).toBe(true);
	await page.goto('/planning'); // stores the period, so the next load starts before /me answers
	await expect(page.getByText('E2E plan A').first()).toBeVisible();
	await page.route('**/api/me', async (route) => {
		if (route.request().method() === 'GET') await new Promise((r) => setTimeout(r, 1500));
		await route.continue();
	});
	const answered = page.waitForResponse((r) => r.request().method() === 'GET' && new URL(r.url()).pathname === '/api/me');
	await page.reload();
	await expect(page.getByText('E2E plan A').first()).toBeVisible();
	await answered;
	await page.locator('header button[aria-controls="accounts-panel"]').locator('visible=true').first().click();
	await page.getByRole('dialog', { name: 'Period and accounts' }).getByRole('switch', { name: 'Include E2E Planning B' }).click();
	await expect(page.getByText('E2E plan B').first()).toBeVisible();
});
