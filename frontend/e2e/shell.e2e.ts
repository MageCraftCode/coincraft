import { expect, test, type Page } from '@playwright/test';
import { makeUser } from './helpers';

const isMobile = () => test.info().project.name === 'mobile';
const unique = (tag: string) => `e2e-shell-${tag}-${test.info().project.name}-${Date.now() % 1e6}@example.test`;
const openMenu = async (page: Page) => {
	if (isMobile()) await page.getByRole('button', { name: /Abrir menú|Open menu/ }).click();
};

test('menu_order', async ({ page }) => {
	await makeUser(page, unique('menu'), 'es');
	await page.goto('/');
	await openMenu(page);
	const nav = page.getByRole('navigation', { name: 'Principal' });
	// Resumen, Gastos and Ingresos carry the period totals under their label.
	await expect(nav.getByRole('link')).toHaveText(
		['Resumen', 'Todos los movimientos', 'Gastos', 'Gráficos de gastos', 'Ingresos', 'Gráficos de ingresos', 'Presupuestos', 'Planificación', 'Revisión', 'Ubicaciones', 'Exportar', 'Importar datos'].map((label) => new RegExp(`^\\s*${label}`))
	);
	const below = page.getByRole('complementary').locator('xpath=.//nav/following-sibling::div');
	await expect(below.getByRole('link', { name: 'Configuración' })).toBeVisible();
	await expect(below.getByRole('button', { name: 'Cerrar sesión' })).toBeVisible();
	await expect(below.getByText(/^e2e-shell-menu-/)).toBeVisible();
	// Nothing to review for a new user: the badge stays hidden.
	await expect(nav.getByRole('link', { name: 'Revisión' })).toHaveText('Revisión');
});

test('mobile_drawer', async ({ page }) => {
	test.skip(!isMobile());
	await makeUser(page, unique('drawer'));
	await page.goto('/');
	const burger = page.getByRole('button', { name: 'Open menu' });
	await expect(burger).toHaveAttribute('aria-expanded', 'false');
	await burger.click();
	await expect(page.getByRole('navigation', { name: 'Primary' })).toBeVisible();
	await expect(page.getByRole('button', { name: 'Close menu' })).toBeFocused();
	await page.keyboard.press('Escape');
	await expect(page.getByRole('navigation', { name: 'Primary' })).toBeHidden();
	await expect(burger).toBeFocused();
	await expect(burger).toHaveAttribute('aria-expanded', 'false');
});

test('drawer_link_moves_focus_to_heading', async ({ page }) => {
	test.skip(!isMobile());
	await makeUser(page, unique('focus'));
	await page.goto('/');
	await page.getByRole('button', { name: 'Open menu' }).click();
	await page.getByRole('link', { name: 'Budgets' }).click();
	await expect(page.getByRole('heading', { name: 'Budgets', level: 1 })).toBeFocused();
});

test('desktop_sidebar', async ({ page }) => {
	test.skip(isMobile());
	await makeUser(page, unique('side'));
	await page.goto('/');
	const side = page.getByRole('complementary').first();
	await expect(side).toBeVisible();
	expect((await side.boundingBox())?.width).toBe(240);
	await expect(page.getByRole('button', { name: 'Open menu' })).toBeHidden();
});

test('aria_current', async ({ page }) => {
	await makeUser(page, unique('current'));
	await page.goto('/expenses');
	await openMenu(page);
	const links = page.getByRole('complementary').getByRole('link');
	await expect(links.and(page.locator('[aria-current="page"]'))).toHaveText([/^\s*Expenses/]);
});

test('theme_dark_default_and_light', async ({ page }) => {
	await makeUser(page, unique('theme'));
	await page.goto('/');
	await expect(page.getByTestId('headline')).toBeVisible();
	await expect(page.locator('html')).toHaveClass(/dark/);
	const origin = new URL(page.url()).origin;
	expect((await page.request.patch('/api/me', { data: { theme: 'light' }, headers: { origin } })).ok()).toBe(true);
	await page.reload();
	await expect(page.locator('html')).not.toHaveClass(/dark/);
});

test('sign_out', async ({ page }) => {
	await makeUser(page, unique('out'));
	await page.goto('/');
	await openMenu(page);
	await page.getByRole('button', { name: 'Sign out' }).click();
	await expect(page).toHaveURL(/\/login$/);
	expect((await page.request.get('/api/me')).status()).toBe(401);
});

test('tabs_arrow_keys', async ({ page }) => {
	await makeUser(page, unique('tabs'));
	await page.goto('/settings');
	const tabs = page.getByRole('tab');
	await tabs.first().focus();
	await page.keyboard.press('ArrowRight');
	await page.keyboard.press('ArrowRight');
	await expect(tabs.nth(2)).toHaveAttribute('aria-selected', 'true');
	await expect(tabs.nth(2)).toBeFocused();
	await page.keyboard.press('ArrowLeft');
	await expect(tabs.nth(1)).toBeFocused();
	await page.keyboard.press('End');
	await expect(tabs.last()).toHaveAttribute('aria-selected', 'true');
	await page.keyboard.press('Home');
	await expect(tabs.first()).toBeFocused();
});

test('light_theme_has_no_dark_flash', async ({ page }) => {
	await makeUser(page, unique('flash'));
	await page.goto('/');
	await expect(page.getByTestId('headline')).toBeVisible();
	const origin = new URL(page.url()).origin;
	await page.request.patch('/api/me', { data: { theme: 'light' }, headers: { origin } });
	await page.reload();
	await expect(page.locator('html')).not.toHaveClass(/dark/);
	// Second load: the stored theme must already be applied when the DOM is parsed, before /me answers.
	await page.route('**/api/me', (route) => route.abort());
	await page.reload();
	await page.waitForLoadState('domcontentloaded');
	expect(await page.evaluate(() => document.documentElement.classList.contains('dark'))).toBe(false);
});

test('bell_at_header_right_edge', async ({ page }) => {
	await makeUser(page, unique('bell'), 'es');
	for (const path of ['/', '/expenses', '/planning', '/locations', '/export', '/import', '/settings']) {
		await page.goto(path);
		const header = page.locator('header');
		await expect(header.getByRole('heading', { level: 1 })).toBeVisible();
		const h = (await header.boundingBox())!;
		const bell = (await header.getByRole('button', { name: /^Avisos/ }).boundingBox())!;
		// 24 px desktop padding (8 px on the phone), plus rounding.
		expect(h.x + h.width - (bell.x + bell.width), path).toBeLessThanOrEqual(isMobile() ? 9 : 25);
	}
});
