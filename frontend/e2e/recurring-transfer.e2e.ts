import { expect, test, type Page, type TestInfo } from '@playwright/test';
import { ADMIN, PW, crToday, makeUser, uniq } from './helpers';

const origin = 'http://localhost:8088';
async function send(page: Page, method: 'post' | 'put', path: string, data: object) {
	const response = await page.request[method](path, { data, headers: { origin } });
	expect(response.ok(), await response.text()).toBe(true);
	return response.json();
}
type Leg = { id: string; amount: string; kind: string; review_state: string };
const legs = async (page: Page) =>
	((await (await page.request.get(`/api/entries?month=${crToday().slice(0, 7)}`, { headers: { origin } })).json()) as Leg[]).filter((e) => e.kind === 'transfer');

/** The right-click menu's Transfer item, then the repeating form filled in; returns after Save. */
async function recurringTransferFromMenu(page: Page, amount: string, from: string, to: string) {
	await page.goto('/expenses');
	await page.getByRole('button', { name: /^New entry/ }).click({ button: 'right' });
	await page.getByRole('menuitem', { name: /^Transfer/ }).click();
	const form = page.getByRole('dialog', { name: 'New transfer' });
	await form.getByLabel('From account').selectOption({ label: from });
	await form.getByLabel('To account').selectOption({ label: to });
	await form.getByLabel('Amount', { exact: true }).fill(amount);
	await form.getByRole('checkbox', { name: 'Repeat' }).check();
	await expect(form.getByText(/^Next:/)).toBeVisible();
	await form.getByRole('button', { name: 'Save' }).click();
	await expect(form).toHaveCount(0);
}

// The job ticks every 2 s in e2e: the occurrence of today shows up as "to confirm" once it ran.
async function waitForConfirm(page: Page, name = /^Confirm Transfer/) {
	await page.goto('/planning');
	const button = page.getByRole('button', { name });
	await expect(async () => {
		await page.reload();
		await expect(button).toBeVisible({ timeout: 1_500 });
	}).toPass({ timeout: 30_000 });
	return button;
}

test('recurring_transfer_same_currency', async ({ page }, info: TestInfo) => {
	await makeUser(page, uniq(`e2e-rt-same-${info.project.name}@example.test`));
	await send(page, 'post', '/api/accounts', { name: 'E2E Corriente', currency: 'CRC', type: 'bank', initial_balance: '100000' });
	await send(page, 'post', '/api/accounts', { name: 'E2E Ahorros', currency: 'CRC', type: 'savings', initial_balance: '0' });
	await recurringTransferFromMenu(page, '5000', 'E2E Corriente · CRC', 'E2E Ahorros · CRC');

	const confirm = await waitForConfirm(page);
	await expect(page.getByText('E2E Corriente › E2E Ahorros').first()).toBeVisible();
	// the Recurring list shows the rule and its menu opens the rule editor without a category
	const list = page.getByRole('region', { name: 'Recurring' });
	await expect(list).toContainText('E2E Corriente › E2E Ahorros');
	await list.getByRole('button', { name: /^Options for/ }).click();
	const dialog = page.getByRole('dialog', { name: 'Recurring transfer' });
	await expect(dialog).toBeVisible();
	await expect(dialog.getByText('Category')).toHaveCount(0);
	await dialog.getByRole('button', { name: 'Cancel' }).click();

	await confirm.click();
	await expect(page.getByRole('button', { name: /^Confirm Transfer/ })).toHaveCount(0);
	const pair = await legs(page);
	expect(pair.map((l) => l.amount).sort()).toEqual(['-5000.0000', '5000.0000']);
	expect(pair.every((l) => l.review_state === 'none')).toBe(true);
	// it is also in the entries list of the month
	await page.goto('/expenses');
	await expect(page.getByText('E2E Corriente ⇄ E2E Ahorros').first()).toBeVisible();
});

test('recurring_transfer_cross_currency_edits_received_amount', async ({ page }, info: TestInfo) => {
	const email = uniq(`e2e-rt-cross-${info.project.name}@example.test`);
	await makeUser(page, email);
	await send(page, 'post', '/api/auth/login', { email: ADMIN, password: PW });
	await send(page, 'put', `/api/admin/fx/rates/${crToday()}`, { buy: '500', sell: '510' });
	await send(page, 'post', '/api/auth/login', { email, password: PW });
	await send(page, 'post', '/api/accounts', { name: 'E2E Colones', currency: 'CRC', type: 'bank', initial_balance: '500000' });
	await send(page, 'post', '/api/accounts', { name: 'E2E Dolares', currency: 'USD', type: 'bank', initial_balance: '0' });
	await recurringTransferFromMenu(page, '50000', 'E2E Colones · CRC', 'E2E Dolares · USD');

	const confirm = await waitForConfirm(page);
	await expect(page.getByText(/100[.,]00 received/).first()).toBeVisible();
	await confirm.click();
	const dialog = page.getByRole('dialog', { name: 'Confirm transfer' });
	// converted at the rate of the day (CRC -> USD divides by the lower one), prefilled and editable
	await expect(dialog.getByLabel('Amount received')).toHaveValue('100.00');
	await dialog.getByLabel('Amount received').fill('98.5');
	await dialog.getByRole('button', { name: 'Confirm' }).click();
	await expect(dialog).toHaveCount(0);
	const pair = await legs(page);
	expect(pair.map((l) => l.amount).sort()).toEqual(['-50000.0000', '98.5000']);
	expect(pair.every((l) => l.review_state === 'none')).toBe(true);
});

test('review_lists_a_transfer_occurrence_and_accepts_it', async ({ page }, info: TestInfo) => {
	await makeUser(page, uniq(`e2e-rt-review-${info.project.name}@example.test`));
	const a = await send(page, 'post', '/api/accounts', { name: 'E2E Corriente', currency: 'CRC', type: 'bank', initial_balance: '100000' });
	const b = await send(page, 'post', '/api/accounts', { name: 'E2E Ahorros', currency: 'CRC', type: 'savings', initial_balance: '0' });
	await send(page, 'post', '/api/rules', { account_id: a.id, to_account_id: b.id, kind: 'transfer', amount: '7000', freq: 'monthly', anchor: crToday() });
	await page.goto('/review');
	const row = page.getByRole('listitem').filter({ hasText: 'E2E Corriente › E2E Ahorros' });
	await expect(async () => {
		await page.reload();
		await expect(row).toBeVisible({ timeout: 1_500 });
	}).toPass({ timeout: 30_000 });
	// labelled as a transfer, no category to pick
	await expect(row).toContainText('Transfer');
	await expect(row.getByRole('button', { name: 'Change' })).toHaveCount(0);
	// the phone has the buttons in the row, the desktop in the detail pane
	if (info.project.name === 'desktop') {
		await row.getByRole('button').first().click();
		await expect(page.getByText('E2E Corriente › E2E Ahorros').nth(1)).toBeVisible();
		await page.getByRole('button', { name: 'Accept' }).click();
	} else await row.getByRole('button', { name: 'Accept' }).click();
	await expect(page.getByRole('heading', { name: 'To review · 0' })).toBeVisible();
	expect((await legs(page)).every((l) => l.review_state === 'none')).toBe(true);
});
