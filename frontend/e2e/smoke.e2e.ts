import { expect, test } from '@playwright/test';
import { signIn } from './helpers';

test('app shell loads and reaches the API', async ({ page }) => {
	await signIn(page);
	await expect(page.getByRole('heading', { name: 'Overview', level: 1 })).toBeVisible();
	await expect(page.getByTestId('headline')).toBeVisible();
});

test('nested path reload serves the SPA, which then routes client-side', async ({ page }) => {
	const res = await page.goto('/some/client/route');
	expect(res?.status()).toBe(200);
	// The SPA booted at a nested path (assets resolved) and rendered its own 404 page.
	await expect(page.getByRole('heading', { name: '404' })).toBeVisible();
});
