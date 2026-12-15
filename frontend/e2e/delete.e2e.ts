import { expect, test, type Locator, type Page, type TestInfo } from '@playwright/test';
import { crAt, crToday, makeUser, uniq } from './helpers';

const origin = 'http://localhost:8088';
const TRANSFER_CONFIRM = 'Delete this transfer? It is removed from the accounts you can edit. This cannot be undone.';
const SPLIT_CONFIRM = 'Delete the split entry? It is deleted whole, with all its parts. This cannot be undone.';

async function send<T>(page: Page, method: 'post' | 'put', path: string, data: object): Promise<T> {
	const response = await page.request[method](path, { data, headers: { origin } });
	expect(response.ok(), await response.text()).toBe(true);
	return response.json() as Promise<T>;
}
type Row = { id: string; kind: string; description: string; amount: string };
const entries = async (page: Page) => (await (await page.request.get(`/api/entries?month=${crToday().slice(0, 7)}`)).json()) as Row[];

async function setup(page: Page, info: TestInfo, suffix: string, second = 'CRC') {
	const user = await makeUser(page, uniq(`e2e-del-${suffix}-${info.project.name}@example.test`));
	const account = (name: string, currency: string) => send<{ id: string }>(page, 'post', '/api/accounts', { name, currency, type: 'bank', initial_balance: '1000' });
	return { user, a: await account('E2E A', 'CRC'), b: await account('E2E B', second) };
}
const transfer = (page: Page, from: string, to: string, amountTo?: string) =>
	send(page, 'post', '/api/transfers', { from_account: from, to_account: to, amount: '700', amount_to: amountTo, occurred_at: crAt('00:10'), description: 'E2E move', idempotency_key: crypto.randomUUID() });

/** Clicks the delete button and answers the native confirm; returns its text. */
async function deleteAnd(page: Page, dialog: Locator, accept: boolean) {
	let message = '';
	page.once('dialog', (d) => {
		message = d.message();
		void (accept ? d.accept() : d.dismiss());
	});
	await dialog.getByRole('button', { name: 'Delete', exact: true }).click();
	return message;
}

test('delete_transfer_asks_first_and_removes_both_legs', async ({ page }, info) => {
	const { a, b } = await setup(page, info, 'xfer');
	await transfer(page, a.id, b.id);
	await page.goto('/expenses');
	await page.getByRole('button', { name: /E2E A ⇄ E2E B/ }).click();
	const dialog = page.getByRole('dialog', { name: 'Edit transfer' });
	expect(await deleteAnd(page, dialog, false)).toBe(TRANSFER_CONFIRM);
	await expect(dialog).toBeVisible();
	expect((await entries(page)).filter((e) => e.kind === 'transfer')).toHaveLength(2);
	await deleteAnd(page, dialog, true);
	await expect(dialog).toHaveCount(0);
	await expect(page.getByRole('button', { name: /E2E A ⇄ E2E B/ })).toHaveCount(0);
	expect(await entries(page)).toHaveLength(0);
});

test('delete_split_from_a_part_removes_it_whole', async ({ page }, info) => {
	const { a } = await setup(page, info, 'split');
	const entry = await send<{ id: string }>(page, 'post', '/api/entries', { kind: 'expense', amount: '10', account_id: a.id, occurred_at: crAt('00:10'), description: 'E2E whole', idempotency_key: crypto.randomUUID() });
	await send(page, 'put', `/api/entries/${entry.id}/split`, { parts: [{ amount: '4', description: 'E2E part one' }, { amount: '6', description: 'E2E part two' }] });
	await page.goto('/expenses');
	await page.getByRole('button', { name: /E2E part one/ }).click();
	const dialog = page.getByRole('dialog', { name: 'Edit entry' });
	await dialog.getByRole('button', { name: 'Show more' }).click();
	// Everything but the two buttons stays read-only.
	await expect(dialog.getByLabel('Amount')).not.toBeEditable();
	await expect(dialog.getByRole('button', { name: 'Use my location' })).toBeDisabled();
	expect(await deleteAnd(page, dialog, true)).toBe(SPLIT_CONFIRM);
	await expect(dialog).toHaveCount(0);
	await expect(page.getByRole('button', { name: /E2E part/ })).toHaveCount(0);
	expect(await entries(page)).toHaveLength(0);
});

test('delete_balance_adjustment', async ({ page }, info) => {
	const { a } = await setup(page, info, 'adjust');
	await send(page, 'post', `/api/accounts/${a.id}/adjust`, { target_balance: '900', note: 'E2E adjust', idempotency_key: crypto.randomUUID() });
	await page.goto('/expenses');
	// Adjustments are not in the expense or income lists; an entry link opens any entry of the period.
	const [adjustment] = await entries(page);
	expect(adjustment.kind).toBe('adjustment');
	await page.goto(`/expenses?entry=${adjustment.id}`);
	const dialog = page.getByRole('dialog', { name: 'Edit entry' });
	await expect(dialog.getByText('Transfers, adjustments and split entries are read-only here.')).toBeVisible();
	await dialog.getByRole('button', { name: 'Show more' }).click();
	expect(await deleteAnd(page, dialog, true)).toBe('Delete this entry?');
	await expect(dialog).toHaveCount(0);
	expect(await entries(page)).toHaveLength(0);
});

test('view_only_has_no_delete_and_an_unwritable_pair_is_explained', async ({ page }, info) => {
	const { user: owner, a, b } = await setup(page, info, 'owner');
	await transfer(page, a.id, b.id);
	const other = await makeUser(page, uniq(`e2e-del-guest-${info.project.name}@example.test`));
	const as = (data: object) => send(page, 'post', '/api/auth/login', data);
	const share = (id: string, permission: string) => send(page, 'put', `/api/accounts/${id}/shares`, { email: other.email, permission });
	await as(owner);
	await share(a.id, 'view');
	await share(b.id, 'view');
	await as(other);
	await page.goto('/expenses');
	await page.getByRole('button', { name: /E2E A.*⇄ E2E B/ }).click();
	const dialog = page.getByRole('dialog', { name: 'Edit transfer' });
	await expect(dialog.getByRole('button', { name: 'Save' }).first()).toBeAttached();
	await expect(dialog.getByRole('button', { name: 'Delete', exact: true })).toHaveCount(0);
	// One editable leg: the button is offered, and the server's refusal is explained.
	await as(owner);
	await share(b.id, 'edit');
	await as(other);
	await page.reload();
	await page.getByRole('button', { name: /E2E A.*⇄ E2E B/ }).click();
	await deleteAnd(page, dialog, true);
	await expect(dialog.getByRole('alert')).toHaveText('You need edit access to both accounts of the transfer.');
	expect(await entries(page)).toHaveLength(2);
});

test('transfer_offline_cannot_save_or_delete', async ({ page, context }, info) => {
	const { a, b } = await setup(page, info, 'offline');
	await transfer(page, a.id, b.id);
	await page.goto('/expenses');
	await page.getByRole('button', { name: /E2E A ⇄ E2E B/ }).click();
	const dialog = page.getByRole('dialog', { name: 'Edit transfer' });
	await expect(dialog.getByRole('button', { name: 'Delete', exact: true })).toBeVisible();
	await context.setOffline(true);
	await expect(dialog.getByRole('status').filter({ hasText: 'read-only while offline' })).toBeVisible();
	await expect(dialog.getByRole('button', { name: 'Delete', exact: true })).toHaveCount(0);
	await expect(dialog.getByRole('button', { name: 'Save' })).toBeDisabled();
	await expect(dialog.getByLabel('Amount', { exact: true })).not.toBeEditable();
});

test('delete_skips_the_view_only_leg_and_the_one_sided_rest_is_deletable', async ({ page }, info) => {
	const { user: owner, a: shared } = await setup(page, info, 'sided');
	const guest = await makeUser(page, uniq(`e2e-del-own-${info.project.name}@example.test`));
	const as = (data: object) => send(page, 'post', '/api/auth/login', data);
	const share = (permission: string) => send(page, 'put', `/api/accounts/${shared.id}/shares`, { email: guest.email, permission });
	await as(owner);
	await share('edit');
	await as(guest);
	const own = await send<{ id: string }>(page, 'post', '/api/accounts', { name: 'E2E Own', currency: 'CRC', type: 'bank', initial_balance: '0' });
	// The view-only leg is the source, so it is the one listed and the first of the pair.
	await transfer(page, shared.id, own.id);
	await as(owner);
	await share('view');
	await as(guest);
	await page.goto('/expenses');
	await page.getByRole('button', { name: /E2E A.*⇄ E2E Own/ }).click();
	const dialog = page.getByRole('dialog', { name: 'Edit transfer' });
	await deleteAnd(page, dialog, true);
	await expect(dialog).toHaveCount(0);

	// Only the view-only side is left; its owner sees a one-sided movement, opened and deleted as an entry.
	await as(owner);
	const left = await entries(page);
	expect(left).toHaveLength(1);
	expect(left[0].amount).toBe('-700.0000');
	await page.goto(`/expenses?entry=${left[0].id}`);
	const survivor = page.getByRole('dialog', { name: 'Edit entry' });
	await survivor.getByRole('button', { name: 'Show more' }).click();
	await deleteAnd(page, survivor, true);
	await expect(survivor).toHaveCount(0);
	expect(await entries(page)).toHaveLength(0);
});

test('linked_one_sided_transfer_outside_the_period_still_opens', async ({ page }, info) => {
	const { user: owner, a: shared, b: private_ } = await setup(page, info, 'link');
	const guest = await makeUser(page, uniq(`e2e-del-link-g-${info.project.name}@example.test`));
	const as = (data: object) => send(page, 'post', '/api/auth/login', data);
	await as(owner);
	await send(page, 'put', `/api/accounts/${shared.id}/shares`, { email: guest.email, permission: 'view' });
	const last = new Date(`${crToday().slice(0, 7)}-01T12:00:00Z`);
	last.setUTCMonth(last.getUTCMonth() - 1);
	const month = last.toISOString().slice(0, 7);
	await send(page, 'post', '/api/transfers', { from_account: shared.id, to_account: private_.id, amount: '700', occurred_at: crAt('10:00', `${month}-10`), description: 'E2E move', idempotency_key: crypto.randomUUID() });
	await as(guest);
	// the guest sees only the shared leg, and last month is not the listed period
	const seen = (await (await page.request.get(`/api/entries?month=${month}`)).json()) as Row[];
	expect(seen).toHaveLength(1);
	await page.goto(`/expenses?entry=${seen[0].id}`);
	await expect(page.getByRole('dialog', { name: 'Edit entry' })).toBeVisible();
});

test('transfer_with_a_hidden_account_edits_and_deletes_both_legs', async ({ page }, info) => {
	const { a, b } = await setup(page, info, 'hidden');
	await transfer(page, a.id, b.id);
	const hide = async (ids: string[]) => expect((await page.request.patch('/api/me', { data: { hidden_accounts: ids }, headers: { origin } })).ok()).toBe(true);
	await hide([b.id]);
	await page.goto('/expenses');
	await page.getByRole('listitem').getByRole('button', { name: /E2E move/ }).click();
	const dialog = page.getByRole('dialog', { name: 'Edit transfer' });
	await expect(dialog.getByLabel('To account')).toHaveValue('');
	await dialog.getByLabel('Amount', { exact: true }).fill('900');
	await dialog.getByRole('button', { name: 'Save' }).click();
	await expect(dialog).toHaveCount(0);
	await hide([]);
	expect((await entries(page)).map((e) => e.amount).sort()).toEqual(['-900.0000', '900.0000']);
	await hide([b.id]);
	await page.reload();
	await page.getByRole('listitem').getByRole('button', { name: /E2E move/ }).click();
	await expect(dialog.getByLabel('To account')).toHaveValue('');
	await deleteAnd(page, dialog, true);
	await expect(dialog).toHaveCount(0);
	await hide([]);
	expect(await entries(page)).toHaveLength(0);
});

test('hidden_source_edit_changes_only_the_received_amount', async ({ page }, info) => {
	const { a, b } = await setup(page, info, 'hidsrc', 'USD');
	await transfer(page, a.id, b.id, '1.5');
	const hide = async (ids: string[]) => expect((await page.request.patch('/api/me', { data: { hidden_accounts: ids }, headers: { origin } })).ok()).toBe(true);
	await hide([a.id]);
	await page.goto('/incomes');
	await page.getByRole('listitem').getByRole('button', { name: /E2E move/ }).click();
	const dialog = page.getByRole('dialog', { name: 'Edit transfer' });
	await expect(dialog.getByLabel('From account')).toHaveValue('');
	await expect(dialog.getByLabel('Amount', { exact: true })).toHaveValue('1.50');
	await dialog.getByLabel('Amount', { exact: true }).fill('9');
	await dialog.getByRole('button', { name: 'Save' }).click();
	await expect(dialog).toHaveCount(0);
	await hide([]);
	expect((await entries(page)).map((e) => e.amount).sort()).toEqual(['-700.0000', '9.0000']);
});

test('a_split_installment_part_offers_no_delete', async ({ page }, info) => {
	const { a } = await setup(page, info, 'cuota');
	const cuota = await send<{ id: string }>(page, 'post', '/api/entries', { kind: 'expense', amount: '12000', installments: 3, account_id: a.id, occurred_at: crAt('00:01'), description: 'E2E cuota', idempotency_key: crypto.randomUUID() });
	await send(page, 'put', `/api/entries/${cuota.id}/split`, { parts: [{ amount: '1500', description: 'E2E cuota one' }, { amount: '2500', description: 'E2E cuota two' }] });
	await page.goto('/expenses');
	const parent = page.waitForResponse((r) => r.url().includes('/api/entries?') && r.url().includes(`account=${a.id}`));
	await page.getByRole('button', { name: /E2E cuota one/ }).click();
	await parent;
	const dialog = page.getByRole('dialog', { name: 'Edit entry' });
	await dialog.getByRole('button', { name: 'Show more' }).click();
	// The notice shows once the accounts have loaded: before that no entry offers Delete.
	await expect(dialog.getByText('Transfers, adjustments and split entries are read-only here.')).toBeVisible();
	await expect(dialog.getByRole('button', { name: 'Delete', exact: true })).toHaveCount(0);
});

test('expense_offline_offers_no_delete', async ({ page, context }, info) => {
	const { a } = await setup(page, info, 'offexp');
	await send(page, 'post', '/api/entries', { kind: 'expense', amount: '10', account_id: a.id, occurred_at: crAt('00:10'), description: 'E2E offline expense', idempotency_key: crypto.randomUUID() });
	await page.goto('/expenses');
	await page.getByRole('button', { name: /E2E offline expense/ }).click();
	const dialog = page.getByRole('dialog', { name: 'Edit entry' });
	await dialog.getByRole('button', { name: 'Show more' }).click();
	await expect(dialog.getByRole('button', { name: 'Delete', exact: true })).toBeVisible();
	await context.setOffline(true);
	await expect(dialog.getByRole('status').filter({ hasText: 'read-only while offline' })).toBeVisible();
	await expect(dialog.getByRole('button', { name: 'Delete', exact: true })).toHaveCount(0);
});

/** Both ends of the zone (panel's left edge to 5 px before the pill, full row height) focus the amount. */
async function expectHitArea(page: Page, dialog: Locator, name: string) {
	const input = dialog.getByLabel(name, { exact: true });
	const row = dialog.getByTestId('amount-row').filter({ has: page.getByLabel(name, { exact: true }) });
	const [frame, box, pill] = await Promise.all([dialog.boundingBox(), row.boundingBox(), row.getByTestId('amount-currency').boundingBox()]);
	// The dialog's own 1 px border is outside the panel on desktop.
	const left = frame!.x + 2;
	const right = pill!.x - 6;
	for (const [x, y] of [[left, box!.y + 1], [left, box!.y + box!.height - 3], [right, box!.y + 1], [right, box!.y + box!.height - 3]]) {
		await dialog.getByLabel('Description').focus();
		await page.mouse.click(x, y);
		await expect(input, `${name} at ${x},${y}`).toBeFocused();
	}
	await dialog.getByLabel('Description').focus();
	await page.mouse.click(pill!.x - 2, box!.y + box!.height / 2);
	await expect(input).not.toBeFocused();
	// A click away from the number must not drop the caret in front of it: typing appends.
	await input.fill('100');
	await dialog.getByLabel('Description').focus();
	await page.mouse.click(left, box!.y + box!.height / 2);
	await page.keyboard.type('5');
	await expect(input, `${name} caret`).toHaveValue('1005');
	await input.fill('');
}

test('amount_hit_area_of_expense_and_income', async ({ page }, info) => {
	await setup(page, info, 'hit');
	for (const [path, name] of [['/expenses', 'New expense'], ['/incomes', 'New income']]) {
		await page.goto(path);
		await page.getByRole('button', { name: /^New entry/ }).click();
		const dialog = page.getByRole('dialog', { name });
		await expect(dialog.getByTestId('amount-currency')).toHaveText('CRC');
		await expectHitArea(page, dialog, 'Amount');
	}
});

test('amount_hit_area_and_keypad_target_of_a_transfer', async ({ page }, info) => {
	await setup(page, info, 'hit2', 'USD');
	await page.goto('/expenses');
	await page.getByRole('button', { name: /^New entry/ }).click({ button: 'right' });
	await page.getByRole('menuitem', { name: /^Transfer/ }).click();
	const dialog = page.getByRole('dialog', { name: 'New transfer' });
	const sent = dialog.getByLabel('Amount', { exact: true });
	const received = dialog.getByLabel('Amount received', { exact: true });
	await expect(received).toBeVisible();
	await expectHitArea(page, dialog, 'Amount');
	await expectHitArea(page, dialog, 'Amount received');
	const key = (k: string) => dialog.getByRole('group', { name: 'Numeric keypad' }).getByRole('button', { name: k, exact: true }).click();
	// The keypad writes into the highlighted amount: the last one touched.
	await key('7');
	await sent.focus();
	await key('5');
	await key('00');
	await expect(received).toHaveValue('7');
	await expect(sent).toHaveValue('500');
	// Same currency: one amount, with the single-amount hit area.
	await dialog.getByLabel('To account').selectOption({ label: 'E2E A · CRC' });
	await expect(received).toHaveCount(0);
	await expect(dialog.getByText('Transfer in CRC')).toBeVisible();
	await expectHitArea(page, dialog, 'Amount');
});
