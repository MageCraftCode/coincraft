import { expect, test, type Page, type TestInfo } from '@playwright/test';
import { makeUser, uniq } from './helpers';

async function post(page: Page, path: string, data: object) {
	const response = await page.request.post(path, { data, headers: { origin: 'http://localhost:8088' } });
	expect(response.ok(), await response.text()).toBe(true);
	return response.json();
}

async function setup(page: Page, info: TestInfo, accounts: number, language: 'en' | 'es' = 'en') {
	await makeUser(page, uniq(`e2e-fab-${info.project.name}@example.test`), language);
	for (let i = 0; i < accounts; i++) await post(page, '/api/accounts', { name: `E2E Fab ${i}`, currency: 'CRC', type: 'bank', initial_balance: '100000' });
	await page.goto('/expenses');
}
const fab = (page: Page, name = 'New entry') => page.getByRole('button', { name: new RegExp(`^${name}`) });
const longPress = async (page: Page) => {
	const box = (await fab(page).boundingBox())!;
	await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
	await page.mouse.down();
	await page.waitForTimeout(600);
	await page.mouse.up();
};

test('tap_keeps_page_kind', async ({ page }, info) => {
	await setup(page, info, 2);
	await fab(page).click();
	await expect(page.getByRole('dialog', { name: 'New expense' })).toBeVisible();
	await expect(page.getByRole('menu')).toHaveCount(0);
});

test('long_press_opens_menu_and_each_item_opens_its_form', async ({ page }, info) => {
	await setup(page, info, 2);
	for (const [item, dialog] of [['Transfer', 'New transfer'], ['Income', 'New income'], ['Expense', 'New expense']]) {
		await longPress(page);
		const menu = page.getByRole('menu', { name: 'New entry type' });
		await expect(menu.getByRole('menuitem')).toHaveCount(3);
		await expect(menu.getByRole('menuitem', { name: /^Expense/ })).toContainText('Default here');
		// The release after the press must not have opened the default form.
		await expect(page.getByRole('dialog')).toHaveCount(0);
		await menu.getByRole('menuitem', { name: new RegExp(`^${item}`) }).click();
		await expect(page.getByRole('dialog', { name: dialog })).toBeVisible();
		await page.keyboard.press('Escape');
		await expect(page.getByRole('dialog')).toHaveCount(0);
	}
});

test('right_click_and_keyboard_open_menu', async ({ page }, info) => {
	await setup(page, info, 2);
	await fab(page).click({ button: 'right' });
	await expect(page.getByRole('menu')).toBeVisible();
	await page.keyboard.press('Escape');
	await expect(page.getByRole('menu')).toHaveCount(0);
	await expect(fab(page)).toBeFocused();
	await expect(fab(page)).toHaveAttribute('aria-expanded', 'false');
	await page.keyboard.press('Shift+Enter');
	await expect(fab(page, 'New entry')).toHaveAttribute('aria-expanded', 'true');
	await expect(page.getByRole('menuitem', { name: /^Expense/ })).toBeFocused();
	await page.keyboard.press('Escape');
	await page.keyboard.press('ArrowUp');
	await expect(page.getByRole('menu')).toBeVisible();
});

test('transfer_needs_two_writable_accounts', async ({ page }, info) => {
	await setup(page, info, 1);
	await longPress(page);
	const item = page.getByRole('menuitem', { name: /^Transfer/ });
	await expect(item).toHaveAttribute('aria-disabled', 'true');
	await expect(item).toContainText('Needs two accounts');
	await item.click({ force: true });
	await expect(page.getByRole('dialog')).toHaveCount(0);
});

test('transfer_from_menu_is_saved', async ({ page }, info) => {
	await setup(page, info, 2);
	await longPress(page);
	await page.getByRole('menuitem', { name: /^Transfer/ }).click();
	const form = page.getByRole('dialog', { name: 'New transfer' });
	await form.getByLabel('Amount', { exact: true }).fill('2500');
	await form.getByLabel('Description').fill('E2E menu transfer');
	await form.getByRole('button', { name: 'Save' }).click();
	await expect(form).toHaveCount(0);
	await expect(page.getByText('E2E menu transfer').first()).toBeVisible();
});

test('menu_in_spanish', async ({ page }, info) => {
	await setup(page, info, 2, 'es');
	await fab(page, 'Nuevo movimiento').click({ button: 'right' });
	await expect(page.getByRole('menuitem', { name: /^Transferencia/ })).toBeVisible();
	await expect(page.getByRole('menuitem', { name: /^Gasto/ })).toContainText('Predeterminado aquí');
});
