import { expect, test, type Page } from '@playwright/test';
import { makeUser, uniq } from './helpers';

// Mis reglas: a merchant rule links planned recurring charges by hand, each with its own margins.
// Same fake mailbox as bank-import.e2e.ts (cargo feature `e2e-fake-mail`). SHOTS_DIR=<dir> saves a screenshot per state.
const APP_PASSWORD = 'e2e fake app password';
const DIR = process.env.SHOTS_DIR;
const origin = (page: Page) => ({ origin: new URL(test.info().project.use.baseURL!).origin });
async function post(page: Page, path: string, data: object, method: 'post' | 'put' = 'post') {
	const res = await page.request[method](`/api${path}`, { data, headers: origin(page) });
	expect(res.ok(), `${path}: ${await res.text()}`).toBe(true);
	return res.json();
}
async function shot(page: Page, name: string) {
	if (!DIR) return;
	await page.waitForTimeout(250);
	await page.screenshot({ path: `${DIR}/${name}-${test.info().project.name}.png` });
}

test('merchant_rule_links_planned_charges_with_margins', async ({ page }) => {
	await makeUser(page, uniq(`e2e-rulelink-${test.info().project.name}@example.test`));
	expect((await page.request.patch('/api/me', { data: { theme: 'light' }, headers: origin(page) })).ok()).toBe(true);
	await post(page, '/bank-import/source', { address: 'titular.prueba@example.com', password: APP_PASSWORD }, 'put');
	await post(page, '/bank-import/source', { address: 'titular.prueba@example.com', book_from: '2000-01-01' }, 'put');
	await post(page, '/bank-import/dry-run', {});
	await post(page, '/bank-import/activate', {});
	const account = await post(page, '/accounts', { name: 'Tarjeta débito', type: 'bank', currency: 'CRC', initial_balance: '0' });
	const category = await post(page, '/categories', { name: 'Hogar y servicios', kind: 'expense' });
	const rule = (description: string, amount: string, anchor: string, variable = false) =>
		post(page, '/rules', { account_id: account.id, kind: 'expense', amount, category_id: category.id, description, freq: 'monthly', anchor, variable });
	const internet = await rule('Internet', '27415', '2026-12-01');
	const celular = await rule('Celular', '12084.29', '2026-12-07', true);
	await post(page, '/rules', { account_id: account.id, kind: 'income', amount: '612000', description: 'Salario 13', freq: 'monthly', anchor: '2026-12-13' });

	await page.goto('/settings?tab=bank-import');
	await page.getByRole('button', { name: 'New rule' }).click();
	const dialog = page.getByRole('dialog', { name: 'New rule' });
	await dialog.getByRole('textbox', { name: 'Merchant' }).fill('FIBRANET TELECOM CIUDAD EJEMPLO');
	await dialog.getByLabel('Category').selectOption(category.id);
	await expect(dialog.getByText('No charge linked')).toBeVisible();
	await shot(page, 'rulelink-new');

	await dialog.getByRole('button', { name: 'Link planned charge' }).click();
	const picker = page.getByRole('dialog', { name: 'Link planned charge' });
	await expect(picker.getByRole('heading', { name: /Expenses/ })).toBeVisible();
	await expect(picker.getByRole('heading', { name: /Income/ })).toBeVisible();
	await picker.getByRole('checkbox', { name: 'Internet' }).check();
	await picker.getByRole('checkbox', { name: 'Celular' }).check();
	await shot(page, 'rulelink-picker');
	await picker.getByRole('button', { name: 'Link 2 charges' }).click();

	await dialog.getByLabel('Amount margin of Internet').fill('2000');
	await dialog.getByLabel('Days of margin of Internet').fill('7');
	await expect(dialog.getByText('Links amounts from ₡25,415.00 to ₡29,415.00, up to 7 days before or after.')).toBeVisible();
	await dialog.getByLabel('Amount margin of Celular').fill('5000');
	// on blur the margin is grouped like other amounts
	await dialog.getByLabel('Amount margin of Internet').click();
	await expect(dialog.getByLabel('Amount margin of Celular')).toHaveValue('5,000.00');
	await expect(dialog.getByText('Links amounts from ₡7,084.29 to ₡17,084.29, up to 5 days before or after.')).toBeVisible();
	await shot(page, 'rulelink-edit');
	await dialog.getByRole('button', { name: 'Create rule' }).click();
	await expect(dialog).toBeHidden();

	const row = page.getByRole('listitem').filter({ hasText: 'fibranet telecom ciudad ejemplo' });
	await expect(row).toContainText('2 planned charges');
	await shot(page, 'rulelink-list');
	type Rule = { id: string; bank_rule_id: string | null; bank_merchant: string | null; amount_tolerance: string | null; match_days: number };
	const rules = async () => new Map(((await (await page.request.get('/api/rules')).json()) as Rule[]).map((r) => [r.id, r]));
	let saved = await rules();
	expect([saved.get(internet.id)?.bank_merchant, saved.get(internet.id)?.amount_tolerance, saved.get(internet.id)?.match_days]).toEqual(['fibranet telecom ciudad ejemplo', '2000.00', 7]);
	expect([saved.get(celular.id)?.amount_tolerance, saved.get(celular.id)?.match_days]).toEqual(['5000.00', 5]);

	// edit: a linked charge shows as already here in the picker; unlink Celular
	await row.getByRole('button', { name: 'Edit rule fibranet telecom ciudad ejemplo' }).click();
	const edit = page.getByRole('dialog', { name: 'Edit rule' });
	await expect(edit.getByLabel('Amount margin of Internet')).toHaveValue('2,000.00');
	await edit.getByRole('button', { name: 'Link planned charge' }).click();
	await expect(picker.getByRole('checkbox', { name: 'Internet' })).toBeDisabled();
	await expect(picker.getByText('Already in this rule')).toHaveCount(2);
	await picker.getByRole('button', { name: 'Back to the rule' }).click();
	await edit.getByRole('button', { name: 'Unlink Celular from this rule' }).click();
	await edit.getByRole('button', { name: 'Save' }).click();
	await expect(edit).toBeHidden();
	await expect(row).toContainText('1 planned charge');
	saved = await rules();
	expect([saved.get(internet.id)?.bank_rule_id !== null, saved.get(celular.id)?.bank_rule_id]).toEqual([true, null]);
	expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
	if (DIR) {
		await page.request.patch('/api/me', { data: { theme: 'dark' }, headers: origin(page) });
		await page.reload();
		await expect(row).toBeVisible();
		await shot(page, 'rulelink-list-dark');
	}
});
