import { expect, test } from '@playwright/test';
import { signIn } from './helpers';

test('CoinCraft branding is visible', async ({ page }) => {
	const manifest = await page.request.get('/manifest.webmanifest');
	expect((await manifest.json()).name).toBe('CoinCraft');

	await page.goto('/login');
	await expect(page).toHaveTitle(/CoinCraft/);
	await expect(page.getByRole('img', { name: 'CoinCraft' })).toBeVisible();
	await expect(page.getByRole('heading', { name: 'CoinCraft' })).toBeVisible();
	await expect(page.locator('svg[aria-hidden="true"]').first()).toBeVisible();
	if (page.viewportSize()?.width === 390) {
		expect(await page.evaluate(() => document.scrollingElement!.scrollWidth)).toBeLessThanOrEqual(390);
	}
	await page.setViewportSize({ width: 800, height: 900 });
	const card = page.locator('section').filter({ has: page.locator('form') });
	expect(await card.evaluate((element) => element.getBoundingClientRect().right)).toBeLessThanOrEqual(800);
	await expect(page.locator('body')).not.toContainText('p-wallet');

	await signIn(page);
	for (const path of ['/', '/settings']) {
		await page.goto(path);
		await expect(page).toHaveTitle(/CoinCraft/);
		await expect(page.locator('header').getByRole('img', { name: 'CoinCraft' })).toBeVisible();
		await expect(page.locator('body')).not.toContainText('p-wallet');
	}
});
