import { expect, test, type Page, type TestInfo } from '@playwright/test';
import { crAt, crToday, makeUser, uniq } from './helpers';

const phone = (info: TestInfo) => info.project.name === 'mobile';
const NAME = /^(Show planned|Mostrar planificados)$/;
const origin = (info: TestInfo) => new URL(info.project.use.baseURL!).origin;
const tomorrow = () => new Date(Date.parse(`${crToday()}T12:00:00Z`) + 864e5).toISOString().slice(0, 10);

async function seed(page: Page, info: TestInfo, tag: string, language: 'en' | 'es' = 'en') {
	await makeUser(page, uniq(`e2e-planned-${tag}-${info.project.name}@example.test`), language);
	const post = async (path: string, data: object) => {
		const r = await page.request.post(path, { data, headers: { origin: origin(info) } });
		expect(r.ok(), await r.text()).toBe(true);
		return r.json();
	};
	const account = await post('/api/accounts', { name: 'E2E Planned', currency: 'CRC', type: 'bank', initial_balance: '0' });
	const hidden = await post('/api/accounts', { name: 'E2E Hidden', currency: 'CRC', type: 'card', initial_balance: '0' });
	const category = await post('/api/categories', { name: 'E2E Out', kind: 'expense' });
	await post('/api/entries', { kind: 'expense', amount: '4790', account_id: account.id, category_id: category.id, description: 'E2E tomorrow', occurred_at: crAt('00:10', tomorrow()), idempotency_key: crypto.randomUUID() });
	const patch = await page.request.patch('/api/me', { data: { hidden_accounts: [hidden.id] }, headers: { origin: origin(info) } });
	expect(patch.ok(), await patch.text()).toBe(true);
}
const openPanel = async (page: Page) => {
	await page.locator('header button[aria-controls="accounts-panel"]').locator('visible=true').first().click();
	return page.getByRole('dialog', { name: /^(Period and accounts|Período y cuentas)$/ });
};

test('phone_titles_are_whole_with_a_hidden_account', async ({ page }, info) => {
	test.skip(!phone(info));
	await seed(page, info, 'titles', 'es');
	for (const [route, title] of [['/', 'Resumen'], ['/budgets', 'Presupuestos'], ['/review', 'Revisión']]) {
		await page.goto(route);
		const h1 = page.getByRole('heading', { level: 1, name: title });
		await expect(h1).toBeVisible();
		expect(await h1.evaluate((e) => e.scrollWidth - e.clientWidth), `${title} is cut`).toBeLessThanOrEqual(0);
		await expect(page.getByRole('button', { name: NAME })).toBeHidden();
	}
});

test('phone_switch_in_the_panel_changes_totals_and_survives_a_reload', async ({ page }, info) => {
	test.skip(!phone(info));
	await seed(page, info, 'switch');
	await page.goto('/graphs/expenses');
	const total = page.getByTestId('movs-total');
	await expect(total).toHaveText('₡4,790.00');
	const panel = await openPanel(page);
	const toggle = panel.getByRole('switch', { name: 'Show planned' });
	await expect(toggle).toHaveAttribute('aria-checked', 'true');
	// It is a setting: not in the account list, not affected by "All accounts".
	await expect(panel.getByRole('switch', { name: /^Include / })).toHaveCount(3);
	await toggle.click();
	await expect(toggle).toHaveAttribute('aria-checked', 'false');
	await expect(panel).toBeVisible();
	await expect(total).toHaveText('₡0.00');
	await page.reload();
	await expect(page.getByTestId('movs-total')).toHaveText('₡0.00');
	const again = await openPanel(page);
	await expect(again.getByRole('switch', { name: 'Show planned' })).toHaveAttribute('aria-checked', 'false');
	await again.getByRole('switch', { name: 'Show planned' }).click();
	await expect(page.getByTestId('movs-total')).toHaveText('₡4,790.00');
});

test('export_keeps_the_button_in_the_top_bar', async ({ page }, info) => {
	await seed(page, info, 'export');
	await page.goto('/export');
	const button = page.getByRole('button', { name: NAME });
	await expect(button).toBeVisible();
	await expect(button).toHaveAttribute('aria-pressed', 'true');
	await button.click();
	await expect(button).toHaveAttribute('aria-pressed', 'false');
});

test('desktop_keeps_the_button_in_the_bar_and_not_in_the_panel', async ({ page }, info) => {
	test.skip(phone(info));
	await seed(page, info, 'desktop');
	await page.goto('/');
	await expect(page.getByRole('button', { name: NAME })).toBeVisible();
	const panel = await openPanel(page);
	await expect(panel.getByRole('switch', { name: 'Show planned' })).toBeHidden();
});

test('phone_switch_does_not_move_while_the_accounts_load', async ({ page }, info) => {
	test.skip(!phone(info));
	await seed(page, info, 'loading');
	await page.route('**/api/accounts', async (route) => {
		await new Promise((resolve) => setTimeout(resolve, 1500));
		await route.continue();
	});
	await page.goto('/');
	const panel = await openPanel(page);
	const row = panel.getByRole('switch', { name: 'Show planned' });
	await expect(panel.getByText(/Loading/)).toBeVisible();
	const before = await row.boundingBox();
	await expect(panel.getByRole('switch', { name: /^Include / }).first()).toBeVisible({ timeout: 10_000 });
	const after = await row.boundingBox();
	expect(after!.y, 'the Show planned row moved when the accounts arrived').toBeCloseTo(before!.y, 0);
});
