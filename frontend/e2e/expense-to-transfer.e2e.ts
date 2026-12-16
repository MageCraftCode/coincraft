import { expect, test, type Page, type TestInfo } from '@playwright/test';
import { crAt, makeUser, uniq } from './helpers';

// Convert an expense into a transfer (issue #29): the entry keeps its id, leaves the spending, a retry changes nothing.
const origin = (info: TestInfo) => new URL(info.project.use.baseURL!).origin;

async function api(page: Page, info: TestInfo, method: 'get' | 'post', path: string, data?: object) {
	const res = await page.request[method](`/api${path}`, { data, headers: { origin: origin(info) } });
	expect(res.ok(), `${path}: ${await res.text()}`).toBe(true);
	return res.json();
}
async function setup(page: Page, info: TestInfo, suffix: string) {
	await makeUser(page, uniq(`e2e-c2t-${suffix}-${info.project.name}@example.test`));
	const id = async (path: string, body: object) => ((await api(page, info, 'post', path, body)) as { id: string }).id;
	const account = await id('/accounts', { name: 'E2E Checking', currency: 'CRC', type: 'bank', initial_balance: '0' });
	const card = await id('/accounts', { name: 'E2E Card', currency: 'CRC', type: 'card', initial_balance: '0' });
	const category = await id('/categories', { name: 'E2E Bills', kind: 'expense' });
	const tag = await id('/tags', { name: 'e2e-monthly' });
	return { account, card, category, tag };
}
const expense = (s: { account: string; category?: string; tag?: string }, extra: object = {}) => ({
	account_id: s.account, kind: 'expense', amount: '85000', occurred_at: crAt('00:01'), description: 'E2E Card payment',
	...(s.category ? { category_id: s.category } : {}), ...(s.tag ? { tag_ids: [s.tag] } : {}), idempotency_key: crypto.randomUUID(), ...extra
});
async function openEntry(page: Page) {
	await page.goto('/expenses');
	await page.getByRole('button', { name: /E2E Card payment/ }).first().click();
	const sheet = page.getByRole('dialog', { name: 'Edit entry' });
	await expect(sheet).toBeVisible();
	return sheet;
}

test('convert_keeps_the_id_and_leaves_the_spending', async ({ page }, info) => {
	const s = await setup(page, info, 'ok');
	const e = (await api(page, info, 'post', '/entries', expense(s))) as { id: string };
	const sheet = await openEntry(page);
	await sheet.getByRole('button', { name: 'Convert to transfer' }).click();
	const dlg = page.getByRole('dialog', { name: 'Convert to transfer' });
	await expect(dlg).toContainText('Choose the destination account to see what changes.');
	// No default destination: the button waits for a choice, and the loss warning names what goes.
	const go = dlg.getByRole('button', { name: 'Convert to transfer' });
	await expect(go).toBeDisabled();
	await dlg.getByLabel('Destination account').selectOption({ label: 'E2E Card · CRC' });
	await expect(dlg).toContainText('This will remove the category E2E Bills, the tags e2e-monthly');
	await expect(go).toBeEnabled();
	await go.click();
	await expect(dlg).toHaveCount(0);
	await expect(page.getByTestId('toast')).toContainText('no longer count as spending');
	// Same id, now the out leg of a transfer; the destination gained the amount.
	const t = (await api(page, info, 'get', `/entries/${e.id}`)) as { kind: string; amount: string; category: unknown; tags: unknown[]; transfer_pair_id: string };
	expect(t).toMatchObject({ kind: 'transfer', amount: '-85000.0000', category: null, tags: [] });
	const accounts = (await api(page, info, 'get', '/accounts')) as { name: string; balance: string }[];
	expect(accounts.find((a) => a.name === 'E2E Card')!.balance).toBe('85000.0000');
	expect(accounts.find((a) => a.name === 'E2E Checking')!.balance).toBe('-85000.0000');
	// A second request changes nothing.
	const again = await page.request.post(`/api/entries/${e.id}/convert-to-transfer`, { data: { to_account: s.card }, headers: { origin: origin(info) } });
	expect(again.status()).toBe(200);
	// Reopened, it is the ordinary transfer sheet without the conversion row.
	await page.goto('/entries');
	await page.getByRole('button', { name: /E2E Card payment/ }).first().click();
	await expect(page.getByRole('dialog', { name: 'Edit transfer' })).toBeVisible();
	await expect(page.getByRole('button', { name: 'Convert to transfer' })).toHaveCount(0);
});

test('convert_is_blocked_for_an_installment_entry_with_a_visible_reason', async ({ page }, info) => {
	const s = await setup(page, info, 'blocked');
	await api(page, info, 'post', '/entries', expense(s, { installments: 3 }));
	const sheet = await openEntry(page);
	const row = sheet.getByRole('button', { name: 'Convert to transfer' });
	await expect(row).toHaveAttribute('aria-disabled', 'true');
	await expect(sheet.locator('#conv-why')).toContainText('it is an installment purchase');
	await row.click({ force: true });
	await expect(page.getByRole('dialog', { name: 'Convert to transfer' })).toHaveCount(0);
});
