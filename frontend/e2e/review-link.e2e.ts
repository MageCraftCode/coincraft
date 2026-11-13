import { expect, test, type Page } from '@playwright/test';
import { makeUser, uniq } from './helpers';

// Review → "To decide": a bank movement outside every margin is linked by hand to a planned charge, the
// merchant is remembered for it, and the toast's Undo puts everything back. Fake mailbox (cargo feature
// `e2e-fake-mail`): `+today` adds a ₡20 000 COMERCIO PRUEBA 1 charge dated now. SHOTS_DIR=<dir> saves screenshots.
const APP_PASSWORD = 'e2e fake app password';
const DIR = process.env.SHOTS_DIR;
const origin = (page: Page) => ({ origin: new URL(test.info().project.use.baseURL!).origin });
async function call(page: Page, path: string, data: object, method: 'post' | 'put' = 'post') {
	const res = await page.request[method](`/api${path}`, { data, headers: origin(page) });
	expect(res.ok(), `${path}: ${await res.text()}`).toBe(true);
	return res.json();
}
async function shot(page: Page, name: string) {
	if (!DIR) return;
	await page.waitForTimeout(250);
	await page.screenshot({ path: `${DIR}/${name}-${test.info().project.name}.png` });
}
const today = () => new Intl.DateTimeFormat('en-CA', { timeZone: 'America/Costa_Rica' }).format(new Date());

test('review_links_a_movement_to_a_planned_charge_and_undoes_it', async ({ page }) => {
	await makeUser(page, uniq(`e2e-reviewlink-${test.info().project.name}@example.test`));
	expect((await page.request.patch('/api/me', { data: { theme: 'light' }, headers: origin(page) })).ok()).toBe(true);
	const account = await call(page, '/accounts', { name: 'Tarjeta débito', type: 'bank', currency: 'CRC', initial_balance: '0' });
	const category = await call(page, '/categories', { name: 'Hogar y servicios', kind: 'expense' });
	const rule = (description: string, amount: string) => call(page, '/rules', { account_id: account.id, kind: 'expense', amount, category_id: category.id, description, freq: 'monthly', anchor: today() });
	const internet = await rule('Internet', '27415');
	const celular = await rule('Celular', '12084.29');
	await rule('Agua', '9200');
	// the merchant pays Internet and Celular, each with a margin ₡20 000 misses: the import sends it to Review
	await call(page, '/bank-import/rules', { merchant: 'COMERCIO PRUEBA 1', category_id: category.id, links: [{ rule_id: internet.id, amount_tolerance: '2000', match_days: 3 }, { rule_id: celular.id, amount_tolerance: '5000', match_days: 3 }] }, 'put');
	await call(page, '/bank-import/source', { address: 'titular+today@example.com', password: APP_PASSWORD, book_from: '2000-01-01' }, 'put');
	await call(page, '/bank-import/dry-run', {});
	await call(page, '/bank-import/account-map', { bank: 'BAC', hint: 'card', digits: '1111', currency: 'CRC', account_id: account.id }, 'put');
	await call(page, '/bank-import/activate', {});
	await call(page, '/bank-import/run', {});

	await page.goto('/review');
	await page.getByRole('tab', { name: /^To decide/ }).click();
	const card = page.getByRole('listitem').filter({ hasText: '₡20,000.00' }).filter({ hasText: 'COMERCIO PRUEBA 1' });
	await expect(card.getByTestId('link-reason')).toHaveText('Outside the margin of Internet (₡25,415–₡29,415)');
	await shot(page, 'reviewlink-card');

	await card.getByRole('button', { name: 'Link to planned charge' }).click();
	const dialog = page.getByRole('dialog', { name: 'Link to planned charge' });
	await expect(dialog.getByText('Expenses of Tarjeta débito, up to 15 days before or after.', { exact: false })).toBeVisible();
	const mine = dialog.locator('section').filter({ hasText: 'From this rule' });
	await expect(mine.getByRole('radio')).toHaveCount(2);
	await mine.getByRole('radio', { name: /^Celular / }).check();
	await expect(dialog.getByRole('checkbox', { name: /Always link this merchant/ })).toBeDisabled();
	await expect(dialog.getByText('Celular is already linked to this rule.')).toBeVisible();
	await shot(page, 'reviewlink-sheet');
	const others = dialog.locator('section').filter({ hasText: 'Other charges of the account' });
	await others.getByRole('radio', { name: /^Agua / }).check();
	await expect(dialog.getByRole('checkbox', { name: /Always link this merchant/ })).toBeChecked();
	await expect(dialog.getByText('The charge takes the bank amount (₡20,000.00)')).toBeVisible();
	await shot(page, 'reviewlink-sheet-other');
	await dialog.getByRole('button', { name: 'Link', exact: true }).click();

	const toast = page.getByTestId('link-toast');
	await expect(toast).toContainText(/Linked to Agua · \d\d\/\d\d\/\d\d/);
	await expect(card).toHaveCount(0);
	const rules = (await (await page.request.get('/api/bank-import/rules')).json()) as { charges: { description: string }[] }[];
	expect(rules[0].charges.map((c) => c.description).sort()).toEqual(['Agua', 'Celular', 'Internet']);
	const day = today();
	const entries = (await (await page.request.get(`/api/entries?month=${day.slice(0, 7)}`)).json()) as { description: string; amount: string }[];
	expect(entries.filter((e) => e.description === 'Agua').map((e) => e.amount)).toEqual(['-20000.0000']);
	await shot(page, 'reviewlink-toast');

	await toast.getByRole('button', { name: 'Undo' }).click();
	await expect(toast).toBeHidden();
	await expect(card.getByRole('button', { name: 'Link to planned charge' })).toBeVisible();
	const after = (await (await page.request.get('/api/bank-import/rules')).json()) as { charges: { description: string }[] }[];
	expect(after[0].charges.map((c) => c.description).sort()).toEqual(['Celular', 'Internet']);
});
