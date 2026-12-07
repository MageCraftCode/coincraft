import { expect, test, type Page, type TestInfo } from '@playwright/test';
import { crToday, makeUser, uniq } from './helpers';
import { formatMoney } from '../src/lib/money';

// A rule's pending occurrence shows in the Planned block of Gastos (tap = the rule), and Planning shows descriptions.
// SHOTS_DIR=<dir> also saves a screenshot per state.
const DIR = process.env.SHOTS_DIR;
const origin = (info: TestInfo) => new URL(info.project.use.baseURL!).origin;
const day = (delta: number) => new Date(Date.parse(`${crToday()}T12:00:00Z`) + delta * 864e5).toISOString().slice(0, 10);

async function post(page: Page, info: TestInfo, path: string, data: object) {
	const res = await page.request.post(`/api${path}`, { data, headers: { origin: origin(info) } });
	expect(res.ok(), `${path}: ${await res.text()}`).toBe(true);
	return (await res.json()) as { id: string };
}
async function shot(page: Page, name: string) {
	if (!DIR) return;
	await page.waitForTimeout(250);
	await page.screenshot({ path: `${DIR}/${name}-${test.info().project.name}.png` });
}

test('show_planned_controls_recurring_rows_and_totals_across_views', async ({ page }, info) => {
	test.skip(day(1).slice(0, 7) !== crToday().slice(0, 7), 'tomorrow is in the next month: the occurrence is not in this one');
	await makeUser(page, uniq(`e2e-recur-${info.project.name}@example.test`));
	const account = await post(page, info, '/accounts', { name: 'E2E CRC', currency: 'CRC', type: 'bank', initial_balance: '0' });
	const category = await post(page, info, '/categories', { name: 'E2E Subs', kind: 'expense' });
	await post(page, info, '/rules', { account_id: account.id, kind: 'expense', amount: '4790', category_id: category.id, description: 'E2E Cinemax Demo', freq: 'monthly', anchor: day(1) });

	await page.goto('/expenses');
	const toggle = page.getByRole('button', { name: 'Show planned' });
	const group = page.getByRole('button', { name: /Planned in/ });
	await expect(group).toHaveAttribute('aria-expanded', 'true');
	const row = page.getByRole('button', { name: /E2E Subs.*Monthly.*E2E Cinemax Demo/ });
	await expect(row).toBeVisible();
	await shot(page, 'planned-block');
	await expect(toggle).toHaveAttribute('aria-pressed', 'true');
	await toggle.click();
	await expect(row).toHaveCount(0);
	await page.goto('/graphs/expenses');
	await expect(toggle).toHaveAttribute('aria-pressed', 'false');
	await expect(page.getByTestId('movs-total')).toHaveText(formatMoney('0', 'CRC', 'en'));
	await toggle.click();
	await expect(page.getByTestId('graph-total')).toHaveText(formatMoney('4790', 'CRC', 'en'));
	await page.goto('/');
	await expect(page.locator(`[data-d="${day(1)}"] [data-kind="exp"]`)).toHaveAttribute('data-filled', 'true');
	await page.goto('/entries');
	await expect(row).toBeVisible();

	await row.click();
	const rule = page.getByRole('dialog', { name: 'Recurring entry' });
	await expect(rule.getByLabel('Description')).toHaveValue('E2E Cinemax Demo');
	await rule.getByLabel('Description').fill('E2E Cinemax Demo Max');
	await rule.getByRole('button', { name: 'Save' }).click();
	await expect(rule).toBeHidden();
	await expect(page.getByRole('button', { name: /E2E Subs.*E2E Cinemax Demo Max/ })).toBeVisible();

	await page.getByRole('button', { name: /E2E Cinemax Demo Max/ }).click();
	await rule.getByRole('button', { name: 'Delete recurring entry' }).click();
	await rule.getByRole('button', { name: 'Yes, delete' }).click();
	await expect(page.getByRole('button', { name: /E2E Cinemax Demo Max/ })).toBeHidden();
});

test('planning_upcoming_rows_show_description_and_chip', async ({ page }, info) => {
	await makeUser(page, uniq(`e2e-recur-plan-${info.project.name}@example.test`));
	const account = await post(page, info, '/accounts', { name: 'E2E CRC', currency: 'CRC', type: 'bank', initial_balance: '0' });
	const category = await post(page, info, '/categories', { name: 'E2E Subs', kind: 'expense' });
	await post(page, info, '/rules', { account_id: account.id, kind: 'expense', amount: '4790', category_id: category.id, description: 'E2E Cinemax Demo MAX LONG DESCRIPTION', freq: 'weekly', anchor: day(2) });
	await post(page, info, '/entries', { kind: 'expense', amount: '30000', account_id: account.id, category_id: category.id, occurred_at: `${day(3)}T10:00`, description: 'E2E PLAZA EJEMPLO', installments: 3, idempotency_key: crypto.randomUUID() });
	await page.goto('/planning');
	const rule = page.getByRole('listitem').filter({ hasText: 'E2E Cinemax Demo MAX LONG DESCRIPTION' }).first();
	await expect(rule).toBeVisible();
	await expect(rule).toContainText('Weekly');
	const cuota = page.getByRole('listitem').filter({ hasText: 'E2E PLAZA EJEMPLO' }).first();
	await expect(cuota).toContainText('Installment 1/3');
	expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
	await rule.scrollIntoViewIfNeeded();
	await shot(page, 'planning-upcoming');
});
