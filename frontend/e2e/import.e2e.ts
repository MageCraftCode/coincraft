import { expect, test, type Page } from '@playwright/test';
import { crToday, makeUser, uniq } from './helpers';

async function setToken(page: Page, token: string) {
	await page.goto('/settings');
	await page.getByRole('tab', { name: 'Import services' }).click();
	const field = page.locator('[data-kind="import_token"]');
	await field.getByRole('button', { name: 'Set' }).click();
	await field.getByLabel(/^Token for /).fill(token);
	await field.getByRole('button', { name: 'Save' }).click();
	await expect(field.getByText(/^Set · updated/)).toBeVisible();
}

test('import_flow', async ({ page }, info) => {
	test.setTimeout(120_000);
	await makeUser(page, uniq(`e2e-import-${info.project.name}@example.test`));
	await page.goto('/settings');
	await page.getByRole('tab', { name: 'Import services' }).click();
	const field = page.locator('[data-kind="import_token"]');
	await field.getByRole('button', { name: 'Set' }).click();
	await field.getByLabel(/^Token for /).fill('e2e-mock-token');
	await field.getByRole('button', { name: 'Save' }).click();
	await expect(field.getByText(/^Set · updated/)).toBeVisible();

	await page.goto('/import');
	await expect(page.getByRole('heading', { name: 'Import data', level: 1 })).toBeVisible();
	await expect(page.getByText('The import token is set.')).toBeVisible();
	await expect(page.getByRole('heading', { name: /^Import from \S/ })).toBeVisible();
	await page.getByRole('button', { name: 'Check source' }).click();
	await expect(page.getByText('Account 1 · USD')).toBeVisible();
	await expect(page.getByText('Account 2 · CRC')).toBeVisible();

	const expense = page.getByRole('group', { name: 'Expense categories' });
	await expense.getByLabel('Category Préstamos').selectOption({ label: 'Merge into Otros' });
	// A category others merge into stays a target.
	await expect(expense.getByLabel('Category Otros')).toBeDisabled();

	await page.getByRole('button', { name: 'Start import' }).click();
	await expect(page.getByText('Everything matches the source')).toBeVisible({ timeout: 60_000 });
	// Presupuestos step and the translated, not raw, skipped-items row.
	await expect(page.getByRole('listitem').filter({ hasText: /^Budgets$/ })).toBeVisible();
	await expect(page.getByRole('row', { name: /^Budgets/ }).getByRole('cell').nth(0)).toHaveText('1');
	await expect(page.getByRole('cell', { name: 'Budget: E2E share' })).toBeVisible();
	await expect(page.getByRole('cell', { name: 'Only regular budgets are supported' })).toBeVisible();
	const entriesRow = page.getByRole('row', { name: /^Entries/ });
	await expect(entriesRow.getByRole('cell').nth(0)).not.toHaveText('0');
	// The merged category is folded into its target: no expense Préstamos, the income one stays.
	const cats = (await (await page.request.get('/api/categories')).json()) as { name: string; kind: string }[];
	const count = (name: string, kind: string) => cats.filter((c) => c.name === name && c.kind === kind).length;
	expect([count('Préstamos', 'expense'), count('Otros', 'expense'), count('Préstamos', 'income')]).toEqual([0, 1, 1]);

	await page.goto('/expenses');
	// Imported entries are in past months: find the newest one through the API, then walk back to it.
	const back = (m: string, n: number) => new Date(Date.UTC(+m.slice(0, 4), +m.slice(5) - 1 - n, 1)).toISOString().slice(0, 7);
	const now = crToday().slice(0, 7);
	let n = 0;
	while (n < 24 && !((await (await page.request.get(`/api/entries?month=${back(now, n)}`)).json()) as { kind: string }[]).some((e) => e.kind === 'expense')) n++;
	expect(n).toBeLessThan(24);
	await expect(page.getByText('Loading…')).toHaveCount(0);
	await page.locator('header button[aria-controls="accounts-panel"]').locator('visible=true').first().click();
	for (let i = 0; i < n; i++) await page.getByRole('button', { name: 'Previous month' }).click();
	await page.getByRole('button', { name: 'Close panel' }).click();
	await expect(page.getByRole('heading', { level: 2 }).first()).toHaveText(/\d/);
	await expect(page.getByRole('tabpanel')).not.toContainText(/\d\d:\d\d/);

	await page.goto('/import');
	await page.getByRole('button', { name: 'Run again' }).click();
	await expect(page.getByText('Everything matches the source')).toBeVisible({ timeout: 60_000 });
	const again = page.getByRole('row', { name: /^Entries/ });
	await expect(again.getByRole('cell').nth(0)).toHaveText('0');
	await expect(again.getByRole('cell').nth(1)).toHaveText('0');
	await expect(page.getByRole('row', { name: /^Budgets/ }).getByRole('cell').nth(0)).toHaveText('0');
});

test('import_budgets_refused_still_completes', async ({ page }, info) => {
	test.setTimeout(120_000);
	await makeUser(page, uniq(`e2e-import-nobud-${info.project.name}@example.test`));
	await setToken(page, 'nobudgets');
	await page.goto('/import');
	await page.getByRole('button', { name: 'Check source' }).click();
	await page.getByRole('button', { name: 'Start import' }).click();
	await expect(page.getByText('Everything matches the source')).toBeVisible({ timeout: 60_000 });
	await expect(page.getByText('The source did not provide budgets, so none were imported.')).toBeVisible();
});

test('import_without_token', async ({ page }, info) => {
	await makeUser(page, uniq(`e2e-import-none-${info.project.name}@example.test`));
	await page.goto('/import');
	await expect(page.getByRole('link', { name: 'Set it in Settings' })).toBeVisible();
	await expect(page.getByRole('button', { name: 'Start import' })).toHaveCount(0);
	await expect(page.getByRole('button', { name: 'Check source' })).toHaveCount(0);
});

test('import_paused_when_token_rejected', async ({ page }, info) => {
	await makeUser(page, uniq(`e2e-import-paused-${info.project.name}@example.test`));
	await setToken(page, 'reject');
	await page.goto('/import');
	await page.getByRole('button', { name: 'Check source' }).click();
	await page.getByRole('button', { name: 'Start import' }).click();
	const alert = page.getByRole('alert');
	await expect(alert).toContainText('The source rejected the token. Replace it in Settings.', { timeout: 30_000 });
	await expect(alert.getByRole('link', { name: 'Settings' })).toHaveAttribute('href', '/settings?tab=import');
});

test('import_failed_shows_error_and_run_again', async ({ page }, info) => {
	await makeUser(page, uniq(`e2e-import-failed-${info.project.name}@example.test`));
	await setToken(page, 'boom');
	await page.goto('/import');
	await page.getByRole('button', { name: 'Check source' }).click();
	await page.getByRole('button', { name: 'Start import' }).click();
	await expect(page.getByRole('alert')).toContainText('The import failed: The source is unavailable. Try again later.', { timeout: 30_000 });
	await expect(page.getByRole('button', { name: 'Run again' })).toBeEnabled();
});

test('import_long_names_do_not_widen_the_page', async ({ page }, info) => {
	test.skip(info.project.name !== 'mobile', 'the 390 px layout is the one at risk');
	await makeUser(page, uniq(`e2e-import-long-${info.project.name}@example.test`));
	await setToken(page, 'longname');
	await page.goto('/import');
	await page.getByRole('button', { name: 'Check source' }).click();
	await expect(page.getByLabel('Category ' + 'x'.repeat(300))).toBeVisible();
	const [scroll, width] = await page.evaluate(() => [document.documentElement.scrollWidth, window.innerWidth]);
	expect(scroll).toBeLessThanOrEqual(width);
});
