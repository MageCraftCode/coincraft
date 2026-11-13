import { expect, test } from '@playwright/test';
import { makeUser, uniq } from './helpers';

// The loader (coin shine) and its status text must show while a slow request is pending, and a busy button keeps its width.
const APP_PASSWORD = 'e2e fake app password';

/** Holds matching requests until `release()`, so the pending state can be asserted. */
async function hold(page: import('@playwright/test').Page, url: string, method: string) {
	let release!: () => void;
	const gate = new Promise<void>((r) => (release = r));
	await page.route(url, async (route) => {
		if (route.request().method() !== method) return route.fallback();
		await gate;
		await route.continue();
	});
	return release;
}

test('bank_import_continue_shows_loader_while_reading_mail', async ({ page }) => {
	await makeUser(page, uniq(`e2e-loader-bank-${test.info().project.name}@example.test`));
	await page.goto('/settings?tab=bank-import');
	await page.getByRole('checkbox', { name: /I understand/ }).check();
	await page.getByRole('button', { name: 'Continue' }).click();
	await page.getByLabel('Email address').fill('titular.prueba@example.com');
	await page.getByRole('textbox', { name: 'App password' }).fill(APP_PASSWORD);
	await page.getByRole('button', { name: 'Test connection' }).click();
	await expect(page.getByRole('status')).toContainText('4 bank emails found');

	const next = page.getByRole('button', { name: 'Continue' });
	const before = (await next.boundingBox())!.width;
	const release = await hold(page, '**/api/bank-import/dry-run', 'POST');
	await next.click();
	const status = page.getByRole('status').filter({ hasText: 'Reading emails…' });
	await expect(status).toContainText('This can take a minute');
	await expect(status.locator('svg.coin')).toBeVisible();
	const busy = page.locator('button[aria-busy="true"]');
	await expect(busy).toBeDisabled();
	expect((await busy.boundingBox())!.width).toBe(before);
	release();
	await expect(page.getByRole('heading', { name: 'Banks found' })).toBeVisible();
	await expect(status).toHaveCount(0);
});

test('profile_save_shows_busy_button', async ({ page }) => {
	await makeUser(page, uniq(`e2e-loader-name-${test.info().project.name}@example.test`));
	await page.goto('/settings?tab=profile');
	const save = page.getByRole('button', { name: 'Save', exact: true });
	await expect(save).toBeEnabled();
	const before = (await save.boundingBox())!.width;
	const release = await hold(page, '**/api/me', 'PATCH');
	await save.click();
	const busy = page.locator('button[aria-busy="true"]');
	await expect(busy).toHaveText(/Saving…/);
	await expect(busy).toBeDisabled();
	expect((await busy.boundingBox())!.width).toBe(before);
	release();
	await expect(page.getByRole('status').filter({ hasText: 'Saved' })).toBeVisible();
	await expect(busy).toHaveCount(0);
});
