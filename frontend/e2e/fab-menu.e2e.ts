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

test('press_released_off_the_button_does_not_swallow_the_next_activation', async ({ page }, info) => {
	await setup(page, info, 2);
	const box = (await fab(page).boundingBox())!;
	await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
	await page.mouse.down();
	await page.waitForTimeout(600);
	await expect(page.getByRole('menu')).toBeVisible();
	await page.mouse.move(box.x + box.width / 2, box.y - 400);
	await page.mouse.up();
	await page.waitForTimeout(150);
	await page.keyboard.press('Escape');
	await expect(page.getByRole('menu')).toHaveCount(0);
	await fab(page).focus();
	await page.keyboard.press('Enter');
	await expect(page.getByRole('dialog', { name: 'New expense' })).toBeVisible();
});

test('press_that_moves_off_before_the_delay_opens_nothing', async ({ page }, info) => {
	await setup(page, info, 2);
	const box = (await fab(page).boundingBox())!;
	await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
	await page.mouse.down();
	await page.mouse.move(box.x + box.width / 2, box.y - 300);
	await page.waitForTimeout(600);
	await page.mouse.up();
	await expect(page.getByRole('menu')).toHaveCount(0);
	await expect(page.getByRole('dialog')).toHaveCount(0);
});

test('touch_long_press_opens_menu_and_tapping_an_item_works', async ({ page }, info) => {
	test.skip(info.project.name !== 'mobile', 'needs a touch device (CDP touch events)');
	await setup(page, info, 2);
	const box = (await fab(page).boundingBox())!;
	const point = [{ x: box.x + box.width / 2, y: box.y + box.height / 2 }];
	const cdp = await page.context().newCDPSession(page);
	await cdp.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: point });
	await page.waitForTimeout(700);
	await cdp.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] });
	await expect(page.getByRole('menu')).toBeVisible();
	await expect(page.getByRole('dialog')).toHaveCount(0);
	// a real tap on an item: the menu must not close under the finger before the click lands
	await page.getByRole('menuitem', { name: /^Income/ }).tap();
	await expect(page.getByRole('dialog', { name: 'New income' })).toBeVisible();
});

test('transfer_item_works_before_the_accounts_arrive', async ({ page }, info) => {
	await setup(page, info, 2);
	await page.route('**/api/accounts', async (route) => {
		await new Promise((r) => setTimeout(r, 800));
		await route.continue();
	});
	await fab(page).click({ button: 'right' });
	await page.getByRole('menuitem', { name: /^Transfer/ }).click();
	await expect(page.getByRole('dialog', { name: 'New transfer' })).toBeVisible();
});

test('failed_accounts_load_is_retried_on_the_next_open', async ({ page }, info) => {
	await setup(page, info, 2);
	let fail = true;
	await page.route('**/api/accounts', (route) => (fail ? route.abort() : route.continue()));
	await fab(page).click({ button: 'right' });
	await expect(page.getByRole('menu')).toBeVisible();
	await page.keyboard.press('Escape');
	fail = false;
	await fab(page).click({ button: 'right' });
	await page.getByRole('menuitem', { name: /^Transfer/ }).click();
	await expect(page.getByRole('dialog', { name: 'New transfer' })).toBeVisible();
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

test('fab_side_setting_moves_button_below_lg_only', async ({ page }, info) => {
	await setup(page, info, 2);
	const width = page.viewportSize()!.width;
	const centre = async () => {
		const box = (await fab(page).boundingBox())!;
		return box.x + box.width / 2;
	};
	// Default is right on every width.
	expect(await centre()).toBeGreaterThan(width / 2);
	await page.goto('/settings?tab=general');
	await page.getByRole('radio', { name: 'Left' }).click();
	await expect(page.getByRole('radio', { name: 'Left' })).toHaveAttribute('aria-checked', 'true');
	await page.goto('/expenses');
	// Phone: left. Desktop: unaffected, still right.
	// The side arrives with GET /me, after the first paint.
	if (width < 1024) await expect.poll(centre).toBeLessThan(width / 2);
	else expect(await centre()).toBeGreaterThan(width / 2);
	await page.goto('/settings?tab=general');
	await page.getByRole('radio', { name: 'Right' }).click();
	await expect(page.getByRole('radio', { name: 'Right' })).toHaveAttribute('aria-checked', 'true');
	await page.goto('/expenses');
	expect(await centre()).toBeGreaterThan(width / 2);
});

test('stored_left_side_is_used_before_me_answers', async ({ page }, info) => {
	await setup(page, info, 1);
	await page.addInitScript(() => localStorage.setItem('pw.fab_side', 'left'));
	await page.route('**/api/me', async (route) => {
		await new Promise((r) => setTimeout(r, 1500));
		await route.continue();
	});
	await page.goto('/expenses');
	const width = page.viewportSize()!.width;
	const box = (await fab(page).boundingBox())!;
	// /me is still pending, so this is the stored value, not the server's.
	if (width < 1024) expect(box.x + box.width / 2).toBeLessThan(width / 2);
	else expect(box.x + box.width / 2).toBeGreaterThan(width / 2);
});
