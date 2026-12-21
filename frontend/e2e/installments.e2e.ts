import { expect, test, type Locator, type Page, type TestInfo } from '@playwright/test';
import { crAt, crToday, makeUser, uniq } from './helpers';

// Compras a plazos: create, list chip, early payoff + undo, convert, delete plan, single-cuota delete refused.
// SHOTS_DIR=<dir> also saves a screenshot per state (both themes).
const DIR = process.env.SHOTS_DIR;
const origin = (info: TestInfo) => new URL(info.project.use.baseURL!).origin;
type Entry = { id: string; amount: string; description: string; installment: { plan_id: string; no: number; n: number; total: string; remaining_after: string; paid: number } | null };

async function api(page: Page, info: TestInfo, method: 'get' | 'post', path: string, data?: object) {
	const res = await page.request[method](`/api${path}`, { data, headers: { origin: origin(info) } });
	expect(res.ok(), `${path}: ${await res.text()}`).toBe(true);
	return res.json();
}
async function setup(page: Page, info: TestInfo, suffix: string) {
	await makeUser(page, uniq(`e2e-inst-${suffix}-${info.project.name}@example.test`));
	const account = (await api(page, info, 'post', '/accounts', { name: 'E2E CRC', currency: 'CRC', type: 'bank', initial_balance: '0' })) as { id: string };
	const category = (await api(page, info, 'post', '/categories', { name: 'E2E Home', kind: 'expense' })) as { id: string };
	return { account: account.id, category: category.id };
}
const key = () => crypto.randomUUID();
const purchase = (s: { account: string; category: string }, extra: object = {}) => ({ account_id: s.account, kind: 'expense', amount: '12000', occurred_at: crAt('00:01'), description: 'E2E Fridge', category_id: s.category, idempotency_key: key(), ...extra });
/** All entries of the next ~13 months, the plan's span. */
async function all(page: Page, info: TestInfo): Promise<Entry[]> {
	const to = new Date(Date.parse(`${crToday()}T12:00:00Z`) + 390 * 864e5).toISOString().slice(0, 10);
	return api(page, info, 'get', `/entries?from=${crToday()}&to=${to}`);
}
async function shot(page: Page, name: string) {
	if (!DIR) return;
	await page.waitForTimeout(250);
	for (const theme of ['dark', 'light']) {
		await page.evaluate((t) => document.documentElement.classList.toggle('dark', t === 'dark'), theme);
		await page.screenshot({ path: `${DIR}/${name}-${test.info().project.name}-${theme}.png` });
	}
	await page.evaluate(() => document.documentElement.classList.add('dark'));
}
async function openEntry(page: Page): Promise<Locator> {
	await page.goto('/expenses');
	await page.getByRole('button', { name: /E2E Fridge/ }).first().click();
	const sheet = page.getByRole('dialog', { name: 'Edit entry' });
	await expect(sheet).toBeVisible();
	return sheet;
}

test('create_12_cuotas_and_list_chip', async ({ page }, info) => {
	await setup(page, info, 'create');
	await page.goto('/expenses');
	await page.getByRole('button', { name: 'New entry' }).click();
	const dialog = page.getByRole('dialog', { name: 'New expense' });
	await dialog.getByLabel('Amount').fill('512000');
	await shot(page, 'b-pago-off');
	await dialog.getByRole('switch', { name: 'Pay in installments' }).click();
	await expect(dialog.getByRole('status')).toContainText('12 × ₡42,666.67');
	await expect(dialog.getByRole('status')).toContainText('(last ₡42,666.63)');
	await shot(page, 'a-new-plan');
	await dialog.getByRole('button', { name: /^Save/ }).click();
	await expect(dialog).toHaveCount(0);
	const entries = (await all(page, info)).filter((e) => e.installment);
	expect(entries).toHaveLength(12);
	expect(entries.map((e) => e.amount).sort().filter((a) => a === '-42666.6700')).toHaveLength(11);
	expect(entries.find((e) => e.installment!.no === 12)!.amount).toBe('-42666.6300');
	// the list chip of this month's cuota
	await expect(page.getByText('Installment 1/12')).toBeVisible();
	await shot(page, 'b-list-chip');
});

test('payoff_then_undo', async ({ page }, info) => {
	const s = await setup(page, info, 'payoff');
	await api(page, info, 'post', '/entries', purchase(s, { installments: 12 }));
	const sheet = await openEntry(page);
	await expect(sheet.getByTestId('plan-card')).toContainText('Total ₡12,000.00 · remaining ₡11,000.00');
	await expect(sheet.getByRole('img', { name: '1 of 12 installments' })).toBeVisible();
	await shot(page, 'c-plan-sheet');
	await sheet.getByRole('button', { name: 'Early payoff' }).click();
	const dlg = page.getByRole('dialog', { name: 'Early payoff' });
	await expect(dlg).toContainText('Future (2 to 12), 11 installments');
	await expect(dlg).toContainText('An expense of ₡11,000.00 will be created and 11 future installments deleted');
	// the sticky action row must not cover the last note line
	const note = await dlg.getByText(/The plan is marked as paid/).boundingBox();
	const bar = await dlg.getByTestId('plan-actions').boundingBox();
	expect(note!.y + note!.height).toBeLessThanOrEqual(bar!.y);
	await shot(page, 'e-payoff-dialog');
	await dlg.getByRole('button', { name: 'Create expense of ₡11,000.00' }).click();
	await expect(dlg).toHaveCount(0);
	const after = (await all(page, info)).filter((e) => e.installment);
	expect(after).toHaveLength(2);
	const off = after.find((e) => e.installment!.no === 0)!;
	expect(off).toMatchObject({ amount: '-11000.0000', description: 'E2E Fridge' });
	await expect(page.getByText('Early payoff 1/12')).toBeVisible();
	// undo from the payoff entry's own sheet
	await page.getByRole('button', { name: /E2E Fridge/ }).filter({ hasText: 'Early payoff' }).click();
	const sheet2 = page.getByRole('dialog', { name: 'Edit entry' });
	await shot(page, 'c-payoff-sheet');
	await sheet2.getByRole('button', { name: 'Undo early payoff' }).click();
	await expect(sheet2).toHaveCount(0);
	const back = (await all(page, info)).filter((e) => e.installment);
	expect(back).toHaveLength(12);
	expect(back.every((e) => e.installment!.no >= 1)).toBe(true);
});

test('payoff_dialog_short_viewport_keeps_note_above_pinned_bar', async ({ page }, info) => {
	const s = await setup(page, info, 'payoffshort');
	await api(page, info, 'post', '/entries', purchase(s, { installments: 12 }));
	await page.setViewportSize({ width: 390, height: 500 });
	const sheet = await openEntry(page);
	await sheet.getByRole('button', { name: 'Early payoff' }).click();
	const dlg = page.getByRole('dialog', { name: 'Early payoff' });
	const note = dlg.getByText(/The plan is marked as paid/);
	await note.scrollIntoViewIfNeeded();
	await dlg.evaluate((d) => d.scrollTo(0, d.scrollHeight));
	const n = (await note.boundingBox())!;
	const bar = (await dlg.getByTestId('plan-actions').boundingBox())!;
	const d = (await dlg.boundingBox())!;
	expect(n.y + n.height).toBeLessThanOrEqual(bar.y);
	// 2px: the dialog border sits outside the scroller's padding box
	expect(Math.abs(d.y + d.height - (bar.y + bar.height))).toBeLessThanOrEqual(2);
});

test('convert_existing_expense', async ({ page }, info) => {
	const s = await setup(page, info, 'convert');
	const e = (await api(page, info, 'post', '/entries', purchase(s, { amount: '6000' }))) as Entry;
	const sheet = await openEntry(page);
	await sheet.getByRole('button', { name: 'Convert to installments' }).click();
	const dlg = page.getByRole('dialog', { name: 'Convert to installments' });
	await dlg.getByRole('button', { name: '6', exact: true }).click();
	await expect(dlg.getByRole('status')).toContainText('6 × ₡1,000.00');
	await shot(page, 'd-convert-dialog');
	await dlg.getByRole('button', { name: 'Convert to 6 installments' }).click();
	await expect(dlg).toHaveCount(0);
	const plan = (await all(page, info)).filter((x) => x.installment);
	expect(plan).toHaveLength(6);
	expect(plan.find((x) => x.installment!.no === 1)!.id).toBe(e.id);
});

test('edit_and_delete_plan', async ({ page }, info) => {
	const s = await setup(page, info, 'delete');
	await api(page, info, 'post', '/entries', purchase(s, { installments: 3 }));
	const sheet = await openEntry(page);
	await sheet.getByRole('button', { name: 'Edit plan' }).click();
	const edit = page.getByRole('dialog', { name: 'Edit plan' });
	await edit.getByLabel('Description').fill('E2E Washer');
	await shot(page, 'x-edit-plan');
	await edit.getByRole('button', { name: 'Save' }).click();
	await expect(edit).toHaveCount(0);
	expect((await all(page, info)).filter((e) => e.description === 'E2E Washer')).toHaveLength(3);
	await page.getByRole('button', { name: /E2E Washer/ }).first().click();
	const sheet2 = page.getByRole('dialog', { name: 'Edit entry' });
	await sheet2.getByRole('button', { name: 'Delete plan' }).click();
	const dlg = page.getByRole('dialog', { name: 'Delete plan' });
	await shot(page, 'f-delete-dialog');
	await dlg.getByRole('button', { name: 'Delete plan' }).click();
	await expect(dlg).toHaveCount(0);
	expect((await all(page, info)).filter((e) => e.installment)).toHaveLength(0);
	await expect(page.getByText(/Installment \d\/3/)).toHaveCount(0);
});

test('single_cuota_has_no_delete_button', async ({ page }, info) => {
	const s = await setup(page, info, 'refuse');
	await api(page, info, 'post', '/entries', purchase(s, { installments: 3 }));
	const sheet = await openEntry(page);
	await sheet.getByRole('button', { name: 'Show more' }).click();
	// plan actions only: the server refuses a lone cuota delete (installment_use_plan), so the button is not offered
	await expect(sheet.getByRole('button', { name: 'Delete', exact: true })).toHaveCount(0);
	await expect(sheet.getByRole('button', { name: 'Delete plan' })).toBeVisible();
	const cuota = (await all(page, info)).find((e) => e.installment)!;
	const res = await page.request.delete(`/api/entries/${cuota.id}`, { headers: { origin: origin(info) } });
	expect(res.status()).toBe(409);
	expect((await res.json()).code).toBe('installment_use_plan');
	expect((await all(page, info)).filter((e) => e.installment)).toHaveLength(3);
});

test('cuota_category_change_notes_and_reaches_later_cuotas', async ({ page }, info) => {
	const s = await setup(page, info, 'cat');
	const other = (await api(page, info, 'post', '/categories', { name: 'E2E Other', kind: 'expense' })) as { id: string };
	await api(page, info, 'post', '/entries', purchase(s, { installments: 3 }));
	const sheet = await openEntry(page);
	await expect(sheet.getByText('This will also apply to the future installments of this plan.')).toBeHidden();
	await sheet.getByRole('radio', { name: 'E2E Other' }).click();
	await expect(sheet.getByText('This will also apply to the future installments of this plan.')).toBeVisible();
	await sheet.getByRole('button', { name: /^Save/ }).click();
	await expect(sheet).toBeHidden();
	const cuotas = (await all(page, info)).filter((e) => e.installment).sort((a, b) => a.installment!.no - b.installment!.no);
	const changed = cuotas.map((e) => (e as Entry & { category: { id: string } }).category.id === other.id);
	// whichever cuota was opened, that one and every later one changed; earlier ones did not
	expect(changed).toContain(true);
	expect(changed.indexOf(true)).toBe(changed.lastIndexOf(false) + 1);
});

test('preview and save a percentage commission on the first installment', async ({ page }, info) => {
	await setup(page, info, 'commission');
	await page.goto('/expenses');
	await page.getByRole('button', { name: 'New entry' }).click();
	const dlg = page.getByRole('dialog', { name: 'New expense' });
	await dlg.getByLabel('Amount').fill('1200');
	await dlg.getByRole('switch', { name: 'Pay in installments' }).click();
	const toggle = dlg.getByLabel('Add commission');
	await toggle.check();
	await dlg.getByLabel('Commission value').fill('-1');
	await expect(dlg.getByRole('button', { name: /^Save/ }).first()).toBeDisabled();
	await toggle.uncheck();
	await expect(dlg.getByRole('status')).toContainText('12 × ₡100.00');
	await toggle.check();
	await dlg.getByLabel('Commission type').selectOption({ label: 'Percentage (%)' });
	await dlg.getByLabel('Commission value').fill('3');
	const preview = dlg.getByRole('status');
	await expect(preview).toContainText('First payment: ₡103.00');
	await dlg.getByLabel('Commission timing').selectOption({ label: 'All on first installment' });
	await expect(preview).toContainText('First payment: ₡136.00');
	await expect(preview).toContainText('Total payable ₡1,236.00');
	await dlg.getByRole('button', { name: /^Save/ }).click();
	await expect(dlg).toHaveCount(0);
	const entries = (await all(page, info)).filter((e) => e.installment);
	expect(entries).toHaveLength(12);
	expect(entries.find((e) => e.installment!.no === 1)).toMatchObject({ amount: '-136.0000', installment: { remaining_after: '1100.0000' } });
	expect(entries.filter((e) => e.amount === '-100.0000')).toHaveLength(11);
});

test('convert with a distributed fixed commission', async ({ page }, info) => {
	const s = await setup(page, info, 'fee-convert');
	await api(page, info, 'post', '/entries', purchase(s));
	const sheet = await openEntry(page);
	await sheet.getByRole('button', { name: 'Convert to installments' }).click();
	const dlg = page.getByRole('dialog', { name: 'Convert to installments' });
	await dlg.getByLabel('Add commission').check();
	await dlg.getByLabel('Commission value').fill('120');
	await expect(dlg.getByRole('status')).toContainText('Last payment: ₡1,010.00');
	await dlg.getByRole('button', { name: 'Convert to 12 installments' }).click();
	await expect(dlg).toHaveCount(0);
	const entries = (await all(page, info)).filter((e) => e.installment);
	expect(entries.filter((e) => e.amount === '-1010.0000')).toHaveLength(12);
	await expect((await openEntry(page)).getByTestId('plan-card')).toContainText('Purchase ₡12,000.00 + commission ₡120.00');
});
