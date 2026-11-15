import { readFileSync } from 'node:fs';
import { expect, test, type Page, type TestInfo } from '@playwright/test';
import { crAt, makeUser, uniq } from './helpers';

const origin = (info: TestInfo) => new URL(info.project.use.baseURL!).origin;
async function post(page: Page, info: TestInfo, path: string, data: object) {
	const response = await page.request.post(path, { data, headers: { origin: origin(info) } });
	expect(response.ok(), await response.text()).toBe(true);
	return response.json();
}

// One expense in the current month, in a category and with a tag, so every filter has something to bite on.
async function setup(page: Page, info: TestInfo) {
	await makeUser(page, uniq(`e2e-export-${info.project.name}@example.test`));
	const account = (await post(page, info, '/api/accounts', { name: 'E2E export account', currency: 'CRC', type: 'bank', initial_balance: '0' })) as { id: string };
	const category = (await post(page, info, '/api/categories', { name: 'Export cat', kind: 'expense' })) as { id: string };
	const other = (await post(page, info, '/api/categories', { name: 'Other cat', kind: 'expense' })) as { id: string };
	const entry = (categoryId: string, description: string) =>
		post(page, info, '/api/entries', { kind: 'expense', amount: '1234.50', account_id: account.id, category_id: categoryId, description, occurred_at: crAt('00:01'), idempotency_key: crypto.randomUUID() });
	await entry(category.id, 'e2e export seed');
	await entry(other.id, 'e2e other seed');
	await page.goto('/export');
	await expect(page.getByRole('heading', { name: 'Format' })).toBeVisible();
}

const generate = (page: Page) => page.getByRole('button', { name: 'Generate file' });
const files = (page: Page) => page.getByRole('region', { name: 'Generated files' });

test('generate_csv_downloads_and_lists', async ({ page }, info) => {
	await setup(page, info);
	const [download] = await Promise.all([page.waitForEvent('download'), generate(page).click()]);
	expect(download.suggestedFilename()).toMatch(/^coincraft-\d{4}-\d{2}-\d{2}_\d{4}-\d{2}-\d{2}\.csv$/);
	const bytes = readFileSync((await download.path())!);
	expect([...bytes.subarray(0, 3)]).toEqual([0xef, 0xbb, 0xbf]);
	expect(bytes.toString('utf8')).toContain('e2e export seed');
	await expect(files(page).getByText(download.suggestedFilename())).toBeVisible();
	await expect(page.getByText('Entries in file: 2')).toBeVisible();
});

test('generate_xlsx', async ({ page }, info) => {
	await setup(page, info);
	await page.getByText('Excel', { exact: true }).click();
	await expect(page.getByRole('radio', { name: /Excel/ })).toBeChecked();
	const [download] = await Promise.all([page.waitForEvent('download'), generate(page).click()]);
	expect(download.suggestedFilename()).toMatch(/\.xlsx$/);
	expect(readFileSync((await download.path())!).length).toBeGreaterThan(0);
});

test('no_kind_disables_generate', async ({ page }, info) => {
	await setup(page, info);
	for (const name of ['Expenses', 'Incomes', 'Transfers']) await page.getByRole('checkbox', { name }).uncheck();
	await expect(generate(page)).toBeDisabled();
	await page.getByRole('checkbox', { name: 'Expenses' }).check();
	await expect(generate(page)).toBeEnabled();
});

// The filter pickers live in the right pane (desktop) or in a sheet (phone).
async function pickerScope(page: Page, info: TestInfo) {
	if (info.project.name !== 'mobile') return page.locator('aside').last();
	await page.getByRole('button', { name: 'Filter categories and tags' }).click();
	return page.getByRole('dialog');
}
const closeSheet = async (page: Page, info: TestInfo) => {
	if (info.project.name === 'mobile') await page.getByRole('button', { name: 'Close' }).click();
};

test('category_filter_chip_and_reset', async ({ page }, info) => {
	await setup(page, info);
	const mobile = info.project.name === 'mobile';
	const chips = page.getByRole('region', { name: 'Current filter' });
	let scope = await pickerScope(page, info);
	await scope.getByRole('button', { name: /Expense categories/ }).click();
	await scope.getByRole('checkbox', { name: 'Export cat' }).check();
	await scope.getByRole('button', { name: 'Back' }).click();
	await expect(scope.getByRole('button', { name: /Expense categories/ })).toContainText('1 selected');
	await closeSheet(page, info);
	if (mobile) await expect(chips.getByText('Export cat')).toBeVisible();
	else await expect(chips).toBeHidden();
	const [download] = await Promise.all([page.waitForEvent('download'), generate(page).click()]);
	const text = readFileSync((await download.path())!).toString('utf8');
	expect(text).toContain('e2e export seed');
	expect(text).not.toContain('e2e other seed');
	await expect(page.getByText('Entries in file: 1')).toBeVisible();
	scope = await pickerScope(page, info);
	await scope.getByRole('button', { name: 'Reset filters' }).click();
	await expect(scope.getByRole('button', { name: /Expense categories/ })).toContainText('All');
	await closeSheet(page, info);
});

test('accounts_row_is_the_shared_exclude', async ({ page }, info) => {
	await setup(page, info);
	const scope = await pickerScope(page, info);
	await scope.getByRole('button', { name: /Accounts/ }).click();
	await scope.getByRole('checkbox', { name: 'E2E export account' }).uncheck();
	await scope.getByRole('button', { name: 'Back' }).click();
	await expect(scope.getByRole('button', { name: /Accounts/ })).toContainText('0 selected');
	await expect.poll(async () => (await (await page.request.get('/api/me')).json()).hidden_accounts.length).toBe(1); // the PATCH is fire-and-forget
	await closeSheet(page, info);
	const [download] = await Promise.all([page.waitForEvent('download'), generate(page).click()]);
	expect(readFileSync((await download.path())!).toString('utf8')).not.toContain('e2e export seed');
});

test('reset_clears_saved_excludes', async ({ page }, info) => {
	await setup(page, info);
	const scope = await pickerScope(page, info);
	await scope.getByRole('button', { name: /Accounts/ }).click();
	await scope.getByRole('checkbox', { name: 'E2E export account' }).uncheck();
	await expect(scope.getByRole('checkbox', { name: 'E2E export account' })).not.toBeChecked();
	await scope.getByRole('button', { name: 'Back' }).click();
	await expect(scope.getByRole('button', { name: /Accounts/ })).toBeFocused();
	const saved = page.waitForResponse((r) => r.url().endsWith('/api/me') && r.request().method() === 'PATCH' && r.request().postData() === '{"hidden_accounts":[]}');
	await scope.getByRole('button', { name: 'Reset filters' }).click();
	await saved;
	await page.reload();
	expect((await (await page.request.get('/api/me')).json()).hidden_accounts).toHaveLength(0);
});

test('failed_file_download_shows_error', async ({ page }, info) => {
	await setup(page, info);
	await page.route('**/api/exports/*/file', (r) => r.fulfill({ status: 500, contentType: 'application/json', body: '{"code":"internal","message":"x"}' }));
	await generate(page).click();
	await expect(page.getByRole('alert')).toBeVisible();
});

test('attachments_make_a_zip', async ({ page }, info) => {
	await setup(page, info);
	await page.getByRole('checkbox', { name: /Attachments/ }).check();
	const [download] = await Promise.all([page.waitForEvent('download'), generate(page).click()]);
	expect(download.suggestedFilename()).toMatch(/\.zip$/);
});

test('reversed_range_disables_generate', async ({ page }, info) => {
	await setup(page, info);
	await page.getByRole('button', { name: 'Custom' }).click();
	await page.getByLabel('From', { exact: true }).fill('2001-02-01');
	await page.getByLabel('To', { exact: true }).fill('2001-01-01');
	await expect(page.getByRole('alert').filter({ hasText: 'start date' })).toBeVisible();
	await expect(generate(page)).toBeDisabled();
});

test('delete_removes_from_list', async ({ page }, info) => {
	await setup(page, info);
	const [download] = await Promise.all([page.waitForEvent('download'), generate(page).click()]);
	const name = download.suggestedFilename();
	await expect(files(page).getByText(name)).toBeVisible();
	page.once('dialog', (d) => d.accept());
	await files(page).getByRole('button', { name: `Delete ${name}` }).click();
	await expect(files(page).getByText(name)).toHaveCount(0);
	await expect(files(page).getByText('No files yet.')).toBeVisible();
});

test('empty_period_says_zero', async ({ page }, info) => {
	await setup(page, info);
	await page.getByRole('button', { name: 'Custom' }).click();
	await page.getByLabel('From', { exact: true }).fill('2001-01-01');
	await page.getByLabel('To', { exact: true }).fill('2001-01-31');
	const [download] = await Promise.all([page.waitForEvent('download'), generate(page).click()]);
	expect(download.suggestedFilename()).toBe('coincraft-2001-01-01_2001-01-31.csv');
	await expect(page.getByText('Entries in file: 0')).toBeVisible();
});
