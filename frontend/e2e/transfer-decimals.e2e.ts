import { expect, test, type Page, type TestInfo } from '@playwright/test';
import { crAt, crToday, makeUser, typeAmount, uniq } from './helpers';

const origin = 'http://localhost:8088';
async function post(page: Page, path: string, data: object) {
	const response = await page.request.post(path, { data, headers: { origin } });
	expect(response.ok(), await response.text()).toBe(true);
	return (await response.json()) as { id: string };
}
const account = (page: Page, name: string, currency: string) => post(page, '/api/accounts', { name, currency, type: 'bank', initial_balance: '0' });
const transfer = (page: Page, from: string, to: string, amount: string, extra: object = {}) =>
	post(page, '/api/transfers', { from_account: from, to_account: to, amount, occurred_at: crAt('00:10'), description: 'E2E move', idempotency_key: crypto.randomUUID(), ...extra });
type Leg = { amount: string; kind: string };
const stored = async (page: Page) => ((await (await page.request.get('/api/entries?month=' + crToday().slice(0, 7), { headers: { origin } })).json()) as Leg[]).filter((e) => e.kind === 'transfer').map((e) => e.amount);

test('transfer_third_decimal_disables_save', async ({ page }, info: TestInfo) => {
	await makeUser(page, uniq(`e2e-tdec-a-${info.project.name}@example.test`));
	const a = await account(page, 'E2E A', 'CRC'), b = await account(page, 'E2E B', 'CRC');
	await transfer(page, a.id, b.id, '700');
	await page.goto('/expenses');
	await page.getByRole('button', { name: /E2E A ⇄ E2E B/ }).click();
	const form = page.getByRole('dialog', { name: 'Edit transfer' });
	const amount = form.getByLabel('Amount', { exact: true });
	await expect(amount).toHaveValue('700.00');
	await expect(amount).toHaveAttribute('aria-invalid', 'false');
	await expect(form.getByRole('button', { name: /^Save/ })).toBeEnabled();
	await form.getByRole('group', { name: 'Numeric keypad' }).getByRole('button', { name: '5', exact: true }).click();
	await expect(amount).toHaveValue('700.005');
	await expect(amount).toHaveAttribute('aria-invalid', 'true');
	await expect(form.getByText('Enter a valid amount.')).toBeVisible();
	await expect(form.getByRole('button', { name: /^Save/ })).toBeDisabled();

	// The expense form is the reference: same keys, same accessible state.
	await page.keyboard.press('Escape');
	await page.getByRole('button', { name: 'New entry' }).click();
	const expense = page.getByRole('dialog', { name: 'New expense' });
	await typeAmount(expense, '700,005');
	await expect(expense.getByLabel('Amount', { exact: true })).toHaveAttribute('aria-invalid', 'true');
	await expect(expense.getByText('Enter a valid amount.')).toBeVisible();
	await expect(expense.getByRole('button', { name: /^Save/ })).toBeDisabled();
});

test('transfer_stored_four_decimals_saves_unchanged', async ({ page }, info: TestInfo) => {
	await makeUser(page, uniq(`e2e-tdec-b-${info.project.name}@example.test`));
	const a = await account(page, 'E2E A', 'CRC'), b = await account(page, 'E2E B', 'USD');
	await transfer(page, a.id, b.id, '700.0050', { amount_to: '1.3475' });
	const before = await stored(page);
	expect(before.sort()).toEqual(['-700.0050', '1.3475']);
	await page.goto('/expenses');
	await page.getByRole('button', { name: /E2E A ⇄ E2E B/ }).click();
	const form = page.getByRole('dialog', { name: 'Edit transfer' });
	await expect(form.getByLabel('Amount', { exact: true })).toHaveValue('700.005');
	await expect(form.getByLabel('Amount received')).toHaveValue('1.3475');
	await form.getByLabel('Description').fill('E2E renamed');
	await expect(form.getByRole('button', { name: /^Save/ })).toBeEnabled();
	await form.getByRole('button', { name: /^Save/ }).click();
	await expect(form).toHaveCount(0);
	expect((await stored(page)).sort()).toEqual(before);
});

// Each amount keeps its four decimals only when it is its own stored text, never the other leg's.
for (const [label, field, other] of [['sent', 'Amount', '1.3475'], ['received', 'Amount received', '700.005']] as const) {
	test(`transfer_other_leg_text_is_not_exempt_${label}`, async ({ page }, info: TestInfo) => {
		await makeUser(page, uniq(`e2e-tdec-${label}-${info.project.name}@example.test`));
		const a = await account(page, 'E2E A', 'CRC'), b = await account(page, 'E2E B', 'USD');
		await transfer(page, a.id, b.id, '700.0050', { amount_to: '1.3475' });
		await page.goto('/expenses');
		await page.getByRole('button', { name: /E2E A ⇄ E2E B/ }).click();
		const form = page.getByRole('dialog', { name: 'Edit transfer' });
		const input = form.getByLabel(field, { exact: true });
		await input.fill(other);
		await expect(input).toHaveAttribute('aria-invalid', 'true');
		await expect(form.getByText('Enter a valid amount.')).toBeVisible();
		await expect(form.getByRole('button', { name: /^Save/ })).toBeDisabled();
	});
}
