import { expect, test } from '@playwright/test';

test.describe('Spanish browser', () => {
	test.use({ locale: 'es-CR' });
	test('login page is in Spanish', async ({ page }) => {
		await page.goto('/login');
		await expect(page.getByRole('button', { name: 'Ingresar' })).toBeVisible();
		await expect(page.getByRole('textbox', { name: 'Correo' })).toBeVisible();
		await expect(page.locator('html')).toHaveAttribute('lang', 'es');
	});
});

test.describe('unsupported browser language', () => {
	test.use({ locale: 'fr-FR' });
	test('falls back to English', async ({ page }) => {
		await page.goto('/login');
		await expect(page.getByRole('button', { name: 'Sign in' })).toBeVisible();
		await expect(page.locator('html')).toHaveAttribute('lang', 'en');
	});
});

test.describe('invite in Spanish', () => {
	test.use({ locale: 'es-CR' });
	test('invalid invite error is translated', async ({ page }) => {
		await page.goto('/invite#inv_bogus');
		await page.getByLabel('Correo').fill('x@example.test');
		await page.getByLabel('Contraseña').fill('violet tractor lagoon sixty');
		await page.getByRole('button', { name: 'Crear cuenta' }).click();
		await expect(page.getByRole('alert')).toHaveText('Esta invitación no es válida, ya se usó o venció. Pide una nueva.');
	});
});

for (const [locale, login, invite] of [
	['en-US', 'Sign in · CoinCraft', 'Create your account · CoinCraft'],
	['es-CR', 'Ingresar · CoinCraft', 'Crea tu cuenta · CoinCraft']
] as const) {
	test.describe(`titles in ${locale}`, () => {
		test.use({ locale });
		test('every page has a translated document title', async ({ page }) => {
			await page.goto('/login');
			await expect(page).toHaveTitle(login);
			await page.goto('/invite#x');
			await expect(page).toHaveTitle(invite);
		});
	});
}
