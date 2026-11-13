import { expect, test } from '@playwright/test';
import { makeUser, uniq } from './helpers';

const formatMoney = (amount: string, currency: string, lang: 'en' | 'es') =>
	new Intl.NumberFormat(lang === 'es' ? 'es-CR' : 'en-US', {
		style: 'currency',
		currencyDisplay: 'narrowSymbol',
		currency,
		minimumFractionDigits: 2,
		maximumFractionDigits: 2
	}).format(amount as unknown as number);

const origin = (baseURL: string) => new URL(baseURL).origin;
async function expectNoHorizontalScroll(page: import('@playwright/test').Page) {
	const [scrollWidth, innerWidth] = await page.evaluate(() => [document.documentElement.scrollWidth, window.innerWidth]);
	expect(scrollWidth).toBeLessThanOrEqual(innerWidth);
}

test('account_crud', async ({ page }, info) => {
	await makeUser(page, uniq(`e2e-account-crud-${info.project.name}@example.test`));
	await page.goto('/accounts');
	await expectNoHorizontalScroll(page);
	await page.getByRole('button', { name: 'New account' }).click();
	await page.getByLabel('Name').fill('E2E Casa');
	await page.getByLabel('Type').selectOption('bank');
	await page.getByLabel('Currency').selectOption('CRC');
	await page.getByLabel('Initial balance').fill('1000.50');
	await page.getByRole('button', { name: 'Save' }).click();

	const row = page.getByRole('link', { name: /E2E Casa/ });
	await expect(row).toContainText(formatMoney('1000.50', 'CRC', 'en'));
	await row.click();
	await expectNoHorizontalScroll(page);
	await page.getByLabel('Name').fill('E2E Casa renamed');
	await page.getByLabel('Balance limit').fill('500');
	await page.getByLabel('Archived').check();
	await Promise.all([
		page.waitForResponse((response) => response.request().method() === 'PATCH' && response.url().includes('/api/accounts/')),
		page.getByRole('button', { name: 'Save' }).click()
	]);
	await expect(page.getByLabel('Name')).toHaveValue('E2E Casa renamed');
	await page.getByRole('link', { name: '← Accounts' }).click();
	await expect(page.getByRole('link', { name: /E2E Casa renamed/ })).toContainText('Archived');

	await page.getByRole('link', { name: /E2E Casa renamed/ }).click();
	page.once('dialog', (dialog) => dialog.accept());
	await page.getByRole('button', { name: 'Delete account' }).click();
	await expect(page).toHaveURL(/\/settings\?tab=accounts$/);
	await expect(page.getByText('E2E Casa renamed')).toHaveCount(0);
});

test('account_sharing', async ({ page }, info) => {
	const owner = await makeUser(page, uniq(`e2e-share-owner-${info.project.name}@example.test`));
	const other = await makeUser(page, uniq(`e2e-share-other-${info.project.name}@example.test`));
	const baseURL = info.project.use.baseURL!;
	let response = await page.request.post('/api/auth/login', { data: owner, headers: { origin: origin(baseURL) } });
	expect(response.ok()).toBe(true);
	response = await page.request.post('/api/accounts', {
		data: { name: 'E2E Shared', currency: 'CRC', type: 'bank', initial_balance: '0' },
		headers: { origin: origin(baseURL) }
	});
	expect(response.ok()).toBe(true);
	const account = (await response.json()) as { id: string };

	await page.goto(`/accounts/${account.id}`);
	await expectNoHorizontalScroll(page);
	await page.getByLabel('Share with email').fill(other.email);
	await page.getByLabel('Permission').selectOption('view');
	await page.getByRole('button', { name: 'Add person' }).click();
	await expect(page.getByText(other.email)).toBeVisible();

	response = await page.request.post('/api/auth/login', { data: other, headers: { origin: origin(baseURL) } });
	expect(response.ok()).toBe(true);
	await page.goto('/accounts');
	await expect(page.getByRole('link', { name: /E2E Shared/ })).toBeVisible();
	await expect(page.getByLabel('Shared account')).toBeVisible();
	await page.getByRole('link', { name: /E2E Shared/ }).click();
	await expect(page.getByRole('button', { name: 'Save' })).toHaveCount(0);

	response = await page.request.post('/api/auth/login', { data: owner, headers: { origin: origin(baseURL) } });
	expect(response.ok()).toBe(true);
	await page.goto(`/accounts/${account.id}`);
	const shareUrl = `**/api/accounts/${account.id}/shares`;
	const rejectPermission = (route: import('@playwright/test').Route) =>
		route.request().method() === 'PUT'
			? route.fulfill({ status: 403, contentType: 'application/json', body: JSON.stringify({ code: 'forbidden', message: 'forbidden' }) })
			: route.continue();
	await page.route(shareUrl, rejectPermission);
	await page.getByLabel(`Permission for ${other.email}`).selectOption('edit');
	await expect(page.getByRole('alert')).toHaveText('You are not allowed to do that.');
	await expect(page.getByLabel(`Permission for ${other.email}`)).toHaveValue('view');
	await page.unroute(shareUrl, rejectPermission);
	await Promise.all([
		page.waitForResponse((res) => res.request().method() === 'PUT' && res.url().endsWith(`/api/accounts/${account.id}/shares`)),
		page.getByLabel(`Permission for ${other.email}`).selectOption('edit')
	]);
	await page.getByRole('button', { name: `Remove ${other.email}` }).click();

	response = await page.request.post('/api/auth/login', { data: other, headers: { origin: origin(baseURL) } });
	expect(response.ok()).toBe(true);
	await page.goto('/accounts');
	await expect(page.getByText('E2E Shared')).toHaveCount(0);
});

for (const [language, locale, message] of [
	['en', 'en-US', 'Enter a name (up to 100 characters).'],
	['es', 'es-CR', 'Escribe un nombre (hasta 100 caracteres).']
] as const) {
	test.describe(`account errors in ${language}`, () => {
		test.use({ locale });
		test('account_errors_translated', async ({ page }, info) => {
			await makeUser(page, uniq(`e2e-account-error-${language}-${info.project.name}@example.test`), language);
			await page.goto('/accounts');
			await page.getByRole('button', { name: language === 'es' ? 'Nueva cuenta' : 'New account' }).click();
			await page.getByLabel(language === 'es' ? 'Nombre' : 'Name').fill(' ');
			await page.getByRole('button', { name: language === 'es' ? 'Guardar' : 'Save' }).click();
			await expect(page.getByRole('alert')).toHaveText(message);
		});
	});
}
