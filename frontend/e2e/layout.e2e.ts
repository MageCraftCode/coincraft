import { expect, test, type Page } from '@playwright/test';
import { ADMIN, PW } from './helpers';

async function noHorizontalScroll(page: Page) {
	const [scroll, width] = await page.evaluate(() => [document.documentElement.scrollWidth, window.innerWidth]);
	expect(scroll).toBeLessThanOrEqual(width);
}

for (const [lang, locale] of [['en', 'en-US'], ['es', 'es-CR']] as const) {
	test.describe(`layout in ${lang}`, () => {
		test.use({ locale });
		test('no page scrolls sideways', async ({ page }) => {
			for (const path of ['/login', '/invite#x']) {
				await page.goto(path);
				await expect(page.locator('html')).toHaveAttribute('lang', lang);
				await noHorizontalScroll(page);
			}
			// API sign-in: the form's labels are in the language under test.
			const res = await page.request.post('/api/auth/login', { data: { email: ADMIN, password: PW }, headers: { origin: test.info().project.use.baseURL! } });
			expect(res.ok()).toBe(true);
			// The admin is stored as `en`; serve its profile in the language under test (longest strings in es).
			await page.route('**/api/me', async (route) => {
				const res = await route.fetch();
				await route.fulfill({ response: res, json: { ...(await res.json()), language: lang } });
			});
			await page.goto('/');
			await expect(page.locator('html')).toHaveAttribute('lang', lang);
			// The admin's balance sign depends on whatever the shared dev DB holds, so accept either wording.
			await expect(page.getByTestId('headline').getByText(lang === 'es' ? /^(disponibles|de más)$/ : /^(available|over)$/)).toBeVisible();
			await noHorizontalScroll(page);
			await expect(page).toHaveTitle(lang === 'es' ? 'Resumen · CoinCraft' : 'Overview · CoinCraft');
			await page.goto('/settings');
			await expect(page).toHaveTitle(lang === 'es' ? 'Configuración · CoinCraft' : 'Settings · CoinCraft');
			const tabs = page.getByRole('tab');
			await expect(tabs).toHaveCount(12);
			// Something each tab only shows once its API data has arrived.
			const es = lang === 'es';
			const loaded = [page.getByLabel(es ? 'Nombre para mostrar' : 'Display name'), page.getByLabel(es ? 'Moneda predeterminada' : 'Default currency'), page.getByText(es ? '(esta)' : '(this one)'), page.getByRole('heading', { name: es ? 'Qué se avisa' : 'What is notified' }), page.getByText('Shared', { exact: true }).first(), page.getByRole('button', { name: es ? 'Nueva cuenta' : 'New account' }), page.getByRole('heading', { name: es ? 'Importa tus movimientos desde los correos del banco' : 'Import your movements from bank emails' }), page.getByRole('heading', { name: es ? 'Asistente IA' : 'AI assistant' }), page.locator('[data-kind]').first(), page.getByLabel(es ? 'Nombre del token' : 'Token name'), page.getByText(ADMIN, { exact: false }).filter({ visible: true }).first(), page.getByTestId('about-version')];
			for (let i = 0; i < loaded.length; i++) {
				await tabs.nth(i).click();
				await expect(tabs.nth(i)).toHaveAttribute('aria-selected', 'true');
				const panel = page.getByRole('tabpanel', { name: (await tabs.nth(i).innerText()).trim() });
				await expect(panel).toBeVisible();
				await expect(loaded[i]).toBeVisible();
				await noHorizontalScroll(page);
			}
		});
	});
}
