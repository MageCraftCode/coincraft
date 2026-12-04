import { expect, test, type Page } from '@playwright/test';
import { crToday, makeUser, uniq, signIn, typeAmount, crAt } from './helpers';

const PNG = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=', 'base64');
const PDF = Buffer.from('%PDF-1.4\n%%EOF\n');
const origin = (baseURL: string) => new URL(baseURL).origin;
const money = (amount: string, currency: string) =>
	new Intl.NumberFormat('en-US', { style: 'currency', currencyDisplay: 'narrowSymbol', currency, minimumFractionDigits: 2, maximumFractionDigits: 2 }).format(amount as unknown as number);

async function post(page: Page, path: string, data: object, baseURL: string) {
	const response = await page.request.post(path, { data, headers: { origin: origin(baseURL) } });
	expect(response.ok(), await response.text()).toBe(true);
	return response.json();
}

async function setup(page: Page, info: import('@playwright/test').TestInfo, suffix: string, currency = 'CRC') {
	const baseURL = info.project.use.baseURL!;
	await makeUser(page, uniq(`e2e-entry-${suffix}-${info.project.name}@example.test`));
	const account = (await post(page, '/api/accounts', { name: `E2E ${currency}`, currency, type: 'bank', initial_balance: '0' }, baseURL)) as { id: string };
	const category = (await post(page, '/api/categories', { name: 'E2E Food', kind: 'expense' }, baseURL)) as { id: string };
	return { baseURL, account, category };
}

async function createExpense(page: Page, amount: string, description: string, account = `E2E CRC`) {
	await page.goto('/expenses');
	await page.getByRole('button', { name: 'New entry' }).click();
	const dialog = page.getByRole('dialog', { name: 'New expense' });
	await typeAmount(dialog, amount);
	const accountSelect = dialog.getByLabel('Account');
	const accountValue = await accountSelect.locator('option').filter({ hasText: account }).getAttribute('value');
	expect(accountValue).not.toBeNull();
	await accountSelect.selectOption(accountValue!);
	await dialog.getByRole('radio', { name: 'E2E Food' }).click();
	await dialog.getByLabel('Description').fill(description);
	await dialog.getByRole('button', { name: /^Save/ }).click();
	await expect(page.getByText(description)).toBeVisible();
}

test('entry_crud', async ({ page }, info) => {
	await setup(page, info, 'crud');
	await createExpense(page, '1500', 'E2E lunch');
	const row = page.getByRole('button', { name: /E2E Food.*E2E lunch/ });
	await expect(row).toContainText(money('1500.0000', 'CRC'));
	await row.click();
	const edit = page.getByRole('dialog', { name: 'Edit entry' });
	await expect(edit.getByLabel('Amount')).toHaveValue('1500.00');
	await edit.getByLabel('Amount').fill('200,25');
	await edit.getByLabel('Description').fill('E2E dinner');
	await edit.getByRole('button', { name: /^Save/ }).click();
	await expect(page.getByText('E2E dinner')).toBeVisible();
	await expect(page.getByRole('button', { name: /E2E Food.*E2E dinner/ })).toContainText(money('200.2500', 'CRC'));
	await page.getByRole('button', { name: /E2E Food.*E2E dinner/ }).click();
	await page.getByRole('button', { name: 'Show more' }).click();
	page.once('dialog', (dialog) => dialog.accept());
	await page.getByRole('button', { name: 'Delete', exact: true }).click();
	await expect(page.getByText('E2E dinner')).toHaveCount(0);
});

test.describe('timezone entry', () => {
	test.use({ timezoneId: 'Europe/Madrid' });
	test('entry_form_time_and_double_submit', async ({ page }, info) => {
		const { baseURL } = await setup(page, info, 'time');
		const today = crToday();
		await page.goto('/expenses');
		await page.getByRole('button', { name: 'New entry' }).click();
		const dialog = page.getByRole('dialog', { name: 'New expense' });
		await typeAmount(dialog, '1');
		await dialog.getByRole('radio', { name: 'E2E Food' }).click();
		await dialog.getByLabel('Date', { exact: true }).fill(today);
		await dialog.getByLabel('Time', { exact: true }).fill('23:30');
		await dialog.getByLabel('Description').fill('E2E midnight');
		await dialog.getByRole('button', { name: /^Save/ }).dblclick();
		await expect(page.getByText('E2E midnight')).toBeVisible();
		await expect(page.getByRole('button', { name: /E2E midnight/ })).toContainText('23:30');
		const response = await page.request.get(`/api/entries?month=${today.slice(0, 7)}`, { headers: { origin: origin(baseURL) } });
		expect(response.ok()).toBe(true);
		expect(((await response.json()) as { description: string }[]).filter((entry) => entry.description === 'E2E midnight')).toHaveLength(1);
	});
});

test('attachment_upload_view_delete', async ({ page }, info) => {
	await setup(page, info, 'attachments');
	await createExpense(page, '5', 'E2E receipt');
	await page.getByRole('button', { name: /E2E receipt/ }).click();
	await page.getByRole('button', { name: 'Show more' }).click();
	const input = page.getByLabel('Add files');
	const imageResponse = page.waitForResponse((response) => response.url().includes('/api/attachments/') && response.request().resourceType() === 'image');
	await input.setInputFiles({ name: 'receipt.png', mimeType: 'image/png', buffer: PNG });
	expect((await imageResponse).status()).toBe(200);
	await expect(page.getByRole('img', { name: 'Attachment image 1' })).toBeVisible();
	await input.setInputFiles({ name: 'receipt.pdf', mimeType: 'application/pdf', buffer: PDF });
	await expect(page.getByRole('link', { name: 'PDF 2' })).toBeVisible();
	await page.getByRole('button', { name: 'Delete attachment 1' }).click();
	await expect(page.getByRole('img', { name: 'Attachment image 1' })).toHaveCount(0);
	await page.getByRole('button', { name: 'Delete attachment 1' }).click();
	await expect(page.getByText('No attachments.')).toBeVisible();
});

test('attachment_errors_are_shown', async ({ page }, info) => {
	await setup(page, info, 'attachment-errors');
	await createExpense(page, '5', 'E2E bad receipt');
	await page.getByRole('button', { name: /E2E bad receipt/ }).click();
	await page.getByRole('button', { name: 'Show more' }).click();
	const input = page.getByLabel('Add files');
	const largeResponse = page.waitForResponse((response) => response.request().method() === 'POST' && response.url().includes('/attachments'));
	await input.setInputFiles({ name: 'huge.png', mimeType: 'image/png', buffer: Buffer.alloc(11 * 1024 * 1024, 1) });
	const large = await largeResponse;
	expect(large.status()).toBe(413);
	expect(await large.json()).toMatchObject({ code: 'too_large' });
	await expect(page.getByRole('alert')).toHaveText('That is too large.');
	await input.setInputFiles({ name: 'page.jpg', mimeType: 'image/jpeg', buffer: Buffer.from('<html>not an image</html>') });
	await expect(page.getByRole('alert')).toHaveText('That file type is not supported.');
});

test('other_user_cannot_download_attachment', async ({ page }, info) => {
	const { baseURL, account, category } = await setup(page, info, 'private');
	const entry = (await post(page, '/api/entries', { kind: 'expense', amount: '1', account_id: account.id, category_id: category.id, occurred_at: '2026-10-27T12:00', description: 'private', idempotency_key: crypto.randomUUID() }, baseURL)) as { id: string };
	const upload = await page.request.post(`/api/entries/${entry.id}/attachments`, { multipart: { file: { name: 'receipt.png', mimeType: 'image/png', buffer: PNG } }, headers: { origin: origin(baseURL) } });
	expect(upload.ok(), await upload.text()).toBe(true);
	const attachment = (await upload.json()) as { id: string };
	await makeUser(page, uniq(`e2e-entry-stranger-${info.project.name}@example.test`));
	const response = await page.request.get(`/api/attachments/${attachment.id}`);
	expect(response.status()).toBe(404);
});

test('default_currency_conversion', async ({ page }, info) => {
	const baseURL = info.project.use.baseURL!;
	const user = await makeUser(page, uniq(`e2e-entry-conversion-${info.project.name}@example.test`));
	await page.request.post('/api/auth/login', { data: { email: 'e2e-admin@example.test', password: process.env.E2E_ADMIN_PASSWORD }, headers: { origin: origin(baseURL) } });
	const today = crToday();
	await page.request.put(`/api/admin/fx/rates/${today}`, { data: { buy: '500', sell: '510' }, headers: { origin: origin(baseURL) } });
	await page.request.post('/api/auth/login', { data: { email: user.email, password: process.env.E2E_ADMIN_PASSWORD }, headers: { origin: origin(baseURL) } });
	await post(page, '/api/accounts', { name: 'E2E USD', currency: 'USD', type: 'bank', initial_balance: '0' }, baseURL);
	await post(page, '/api/accounts', { name: 'E2E CRC', currency: 'CRC', type: 'bank', initial_balance: '0' }, baseURL);
	await post(page, '/api/categories', { name: 'E2E Food', kind: 'expense' }, baseURL);
	await createExpense(page, '10', 'E2E dollars', 'E2E USD');
	await expect(page.getByRole('button', { name: /E2E dollars/ })).toContainText(money('5100.0000', 'CRC'));
	await page.goto('/settings');
	await page.getByRole('tab', { name: 'General' }).click();
	await page.getByLabel('Default currency').selectOption('USD');
	await page.getByRole('button', { name: 'Save' }).click();
	await expect(page.getByRole('status')).toHaveText('Saved.');
	await createExpense(page, '1000', 'E2E colones', 'E2E CRC');
	await expect(page.getByRole('button', { name: /E2E colones/ })).toContainText(money('2.0000', 'USD'));
});

test('transfer_leg_opens_transfer_form', async ({ page }, info) => {
	const { baseURL, account } = await setup(page, info, 'transfer');
	const other = (await post(page, '/api/accounts', { name: 'E2E Other', currency: 'CRC', type: 'bank', initial_balance: '0' }, baseURL)) as { id: string };
	await post(page, '/api/transfers', { from_account: account.id, to_account: other.id, amount: '7', occurred_at: crAt('00:10'), description: 'E2E move', idempotency_key: crypto.randomUUID() }, baseURL);
	await page.goto('/expenses');
	await page.getByRole('button', { name: /E2E CRC ⇄ E2E Other/ }).click();
	await expect(page.getByRole('dialog', { name: 'Edit transfer' })).toBeVisible();
});

test('split_part_opens_read_only_parent_not_listed', async ({ page }, info) => {
	const { baseURL, account, category } = await setup(page, info, 'split');
	const entry = (await post(page, '/api/entries', { kind: 'expense', amount: '10', account_id: account.id, category_id: category.id, occurred_at: crAt('00:10'), description: 'E2E split parent', idempotency_key: crypto.randomUUID() }, baseURL)) as { id: string };
	const split = await page.request.put(`/api/entries/${entry.id}/split`, { data: { parts: [{ amount: '4', category_id: category.id, description: 'E2E split part' }, { amount: '6', category_id: category.id, description: 'E2E split other' }] }, headers: { origin: origin(baseURL) } });
	expect(split.ok(), await split.text()).toBe(true);
	await page.goto('/expenses');
	await expect(page.getByRole('button', { name: /E2E split parent/ })).toHaveCount(0);
	for (const name of [/E2E split part/]) {
		await page.getByRole('button', { name }).first().click();
		await expect(page.getByText('Transfers, adjustments and split entries are read-only here.')).toBeVisible();
		await expect(page.getByLabel('Amount')).not.toBeEditable();
		await expect(page.getByRole('button', { name: /^Save/ })).toBeDisabled();
		await page.keyboard.press('Escape');
		await expect(page.getByLabel('Amount')).toHaveCount(0);
	}
});

test('admin_fx_panel', async ({ page }, info) => {
	// The FX source is global state: both projects running at once would flip it under each other.
	test.skip(info.project.name !== 'desktop', 'shared FX source; runs once, on desktop');
	await signIn(page);
	const original = (await (await page.request.get('/api/admin/fx')).json()).source;
	const headers = { origin: new URL(page.url()).origin };
	const exchangeRates = page.getByRole('region', { name: 'Exchange rates' });
	const saveSource = async (source: 'bccr' | 'manual') => {
		await exchangeRates.getByLabel('Source').selectOption(source);
		const [response] = await Promise.all([
			page.waitForResponse((r) => r.request().method() === 'PUT' && new URL(r.url()).pathname === '/api/admin/fx/source'),
			exchangeRates.getByRole('button', { name: 'Save source' }).click(),
		]);
		expect(response.ok()).toBe(true);
		await expect(exchangeRates.getByRole('status')).toHaveText('Save');
	};
	try {
		await page.goto('/settings');
		await page.getByRole('tab', { name: 'Administration' }).click();
		await saveSource('bccr');
		await saveSource('manual');
		const today = crToday();
		await page.getByLabel('Day', { exact: true }).fill(today);
		await page.getByLabel('Buy', { exact: true }).fill('500');
		await page.getByLabel('Sell (optional)').fill('510');
		await page.getByRole('button', { name: 'Save', exact: true }).click();
		await expect(page.getByText(`${today} · buy 500 · sell 510 · manual`)).toBeVisible();
	} finally {
		await page.request.put('/api/admin/fx/source', { data: original, headers });
	}
});
