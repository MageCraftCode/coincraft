import { expect, test } from '@playwright/test';
import { makeUser, signIn } from './helpers';

test.use({ serviceWorkers: 'allow' });

const unique = () => `e2e-pwa-${test.info().project.name}-${Date.now() % 1e6}@example.test`;

test('manifest_valid', async ({ page }) => {
	const response = await page.request.get('/manifest.webmanifest');
	expect(response.ok()).toBe(true);
	const manifest = await response.json();
	expect(manifest).toMatchObject({
		name: 'CoinCraft',
		short_name: 'CoinCraft',
		start_url: '/',
		display: 'standalone',
		background_color: '#0e1014',
		theme_color: '#0e1014'
	});
	expect(manifest.icons).toEqual(expect.arrayContaining([
		{ src: '/icons/icon-192.png', sizes: '192x192', type: 'image/png' },
		{ src: '/icons/icon-512.png', sizes: '512x512', type: 'image/png' },
		{ src: '/icons/icon-maskable-512.png', sizes: '512x512', type: 'image/png', purpose: 'maskable' }
	]));
	await page.goto('/login');
	for (const icon of manifest.icons) {
		const iconResponse = await page.request.get(icon.src);
		expect(iconResponse.status()).toBe(200);
		expect(iconResponse.headers()['content-type']).toContain('image/png');
		const hasCoinCraftArtwork = await page.evaluate(async (src) => {
			const image = new Image();
			image.src = src;
			await image.decode();
			const canvas = document.createElement('canvas');
			canvas.width = image.width;
			canvas.height = image.height;
			const context = canvas.getContext('2d')!;
			context.drawImage(image, 0, 0);
			const pixels = context.getImageData(0, 0, image.width, image.height).data;
			let hasMark = false;
			let hasBackground = false;
			for (let index = 0; index < pixels.length; index += 4) {
				const [red, green, blue, alpha] = pixels.slice(index, index + 4);
				hasMark ||= alpha > 200 && Math.abs(red - 197) < 24 && Math.abs(green - 139) < 24 && Math.abs(blue - 24) < 24;
				hasBackground ||= alpha > 200 && red < 24 && green < 24 && blue < 28;
			}
			return hasMark && hasBackground;
		}, icon.src);
		expect(hasCoinCraftArtwork).toBe(true);
	}
});

test('sw_registered', async ({ page }) => {
	await page.goto('/login');
	const scope = await page.evaluate(async () => (await navigator.serviceWorker.ready).scope);
	expect(new URL(scope).pathname).toBe('/');
});

test('api_not_cached', async ({ page }) => {
	await signIn(page);
	await page.goto('/');
	await page.evaluate(() => navigator.serviceWorker.ready);
	await expect.poll(() => page.evaluate(() => !!navigator.serviceWorker.controller)).toBe(true);
	// The worker must leave /api alone: the request goes straight to the network, never through respondWith.
	const [fresh] = await Promise.all([page.waitForResponse((r) => new URL(r.url()).pathname === '/api/me'), page.evaluate(() => fetch('/api/me'))]);
	expect(fresh.fromServiceWorker()).toBe(false);
});

test('offline_shell', async ({ page, context }) => {
	await makeUser(page, unique());
	await page.goto('/');
	await expect(page.getByTestId('headline')).toBeVisible();
	await page.evaluate(() => navigator.serviceWorker.ready);
	await expect.poll(() => page.evaluate(() => !!navigator.serviceWorker.controller)).toBe(true);
	await context.setOffline(true);
	await page.reload();
	await expect(page.getByText('Offline — showing the last loaded page')).toBeVisible();
	await expect(page.getByText(/This site can’t be reached|Unable to connect/i)).toHaveCount(0);
	await context.setOffline(false);
	await expect(page.getByText('Offline — showing the last loaded page')).toHaveCount(0);
});
