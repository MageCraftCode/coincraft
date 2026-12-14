import { expect, test, type Page, type TestInfo } from '@playwright/test';
import { crToday, makeUser, uniq } from './helpers';

const origin = (info: TestInfo) => new URL(info.project.use.baseURL!).origin;
const send = async (page: Page, info: TestInfo, method: 'post' | 'patch', path: string, data: object) => {
	const res = await page.request[method](path, { data, headers: { origin: origin(info) } });
	expect(res.ok(), await res.text()).toBe(true);
	return res.json();
};
/** Label (YYYY-MM) of the financial month holding `date`, for start day `s`. */
const labelOf = (date: string, s: number) => (Number(date.slice(8)) >= s ? date.slice(0, 7) : new Date(Date.UTC(+date.slice(0, 4), +date.slice(5, 7) - 2, 1)).toISOString().slice(0, 7));
const user = (page: Page, info: TestInfo, tag: string) => makeUser(page, uniq(`e2e-ms-${tag}-${info.project.name}@example.test`));
const mobile = (info: TestInfo) => info.project.name === 'mobile';
/** The period range as shown in the top bar (desktop) or the subtitle (phone). */
const rangeShown = (page: Page, info: TestInfo) => (mobile(info) ? page.locator('header button[aria-controls="accounts-panel"]').first() : page.getByTestId('period-range'));

test('setting_saves_and_the_top_bar_shows_the_range', async ({ page }, info) => {
	await user(page, info, 'set');
	await page.goto('/settings?tab=general');
	await page.getByLabel('Financial month start').selectOption('15');
	await expect(page.getByTestId('month-start-help')).toHaveText('Your month runs from day 15 to day 14 of the next month.');
	await page.getByRole('button', { name: 'Save' }).click();
	await expect(page.getByRole('status').filter({ hasText: 'Saved' })).toBeVisible();
	const me = await (await page.request.get('/api/me')).json();
	expect(me.month_start_day).toBe(15);
	await page.goto('/');
	await expect(page.getByTestId('headline')).toBeVisible();
	await expect(rangeShown(page, info)).toContainText(/15 \w+ – 14 \w+/);
	// The shown range is the one the backend summed.
	const s = await (await page.request.get(`/api/summary?month=${labelOf(crToday(), 15)}`)).json();
	expect([s.from.slice(8), s.to.slice(8)]).toEqual(['15', '15']);
	await expect(page.getByTestId('resumen-period')).toContainText(/15 \w+ – 14 \w+/);
	// Only 1..28 are offered.
	await page.goto('/settings?tab=general');
	await expect(page.getByLabel('Financial month start').locator('option')).toHaveCount(28);
});

test('resumen_chart_axis_starts_at_the_start_day_and_wraps', async ({ page }, info) => {
	await user(page, info, 'chart');
	await send(page, info, 'patch', '/api/me', { month_start_day: 15 });
	await page.goto('/');
	await expect(page.getByTestId('headline')).toBeVisible();
	const days = page.locator('button[data-d]');
	await expect(days.first()).toHaveAttribute('data-d', /-15$/);
	await expect(days.last()).toHaveAttribute('data-d', /-14$/);
	await expect(days.first().locator('span.num')).toHaveText('15');
	await expect(page.getByTestId('month-divider')).toHaveCount(1);
	// the day after the divider is the 1st, and a month tag sits under the first column and the changing one
	await expect(page.getByTestId('month-divider').locator('xpath=..')).toHaveAttribute('data-d', /-01$/);
	await expect(page.getByText('Dashed line: month change')).toBeVisible();
});

test('start_day_1_is_the_calendar_month', async ({ page }, info) => {
	await user(page, info, 'one');
	await page.goto('/');
	await expect(page.getByTestId('headline')).toBeVisible();
	await expect(rangeShown(page, info)).toContainText(/01 \w+ – (28|29|30|31) \w+/);
	const days = page.locator('button[data-d]');
	await expect(days.first()).toHaveAttribute('data-d', /-01$/);
	await expect(page.getByTestId('month-divider')).toHaveCount(0);
});

test('budgets_show_the_period_line', async ({ page }, info) => {
	await user(page, info, 'bud');
	await send(page, info, 'patch', '/api/me', { month_start_day: 15 });
	const cat = (await send(page, info, 'post', '/api/categories', { name: 'E2E ms', kind: 'expense' })) as { id: string };
	await send(page, info, 'post', '/api/budgets', { name: 'E2E ms budget', category_id: cat.id, limit: '1000', start_month: labelOf(crToday(), 15) });
	await page.goto('/budgets');
	await expect(page.getByTestId('budgets-period')).toContainText(/15 \w+ – 14 \w+/);
	const card = page.getByRole('article', { name: 'E2E ms budget' });
	await expect(card).toContainText(/15 \w+ – 14 \w+/);
	await card.getByRole('button', { name: 'Show history' }).click();
	await expect(page.getByTestId('month-divider')).toHaveCount(1);
});

test('planning_drill_in_opens_the_entry_of_its_own_period', async ({ page }, info) => {
	await user(page, info, 'plan');
	await send(page, info, 'patch', '/api/me', { month_start_day: 15 });
	const acc = (await send(page, info, 'post', '/api/accounts', { name: 'E2E ms acc', currency: 'CRC', type: 'bank', initial_balance: '0' })) as { id: string };
	// The next 5th: before the 15th, so a calendar-month fetch (the old bug) would miss it.
	const t = crToday();
	const d = new Date(Date.UTC(+t.slice(0, 4), +t.slice(5, 7) - 1 + (Number(t.slice(8)) >= 5 ? 1 : 0), 5)).toISOString().slice(0, 10);
	await send(page, info, 'post', '/api/entries', { kind: 'expense', amount: '300', account_id: acc.id, occurred_at: `${d}T10:00`, description: 'E2E drill', idempotency_key: crypto.randomUUID() });
	await page.goto('/planning');
	await page.getByRole('button', { name: /E2E drill/ }).click();
	await expect(page.getByRole('dialog', { name: 'Edit entry' }).getByLabel('Amount')).toHaveValue('300.00');
});
