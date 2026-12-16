import { expect, test, type Page, type TestInfo } from '@playwright/test';
import { makeUser, uniq } from './helpers';

// Category icon picker (issue #78): closed field, dialog with search, tap marks, "Use this icon" confirms.
const origin = (info: TestInfo) => new URL(info.project.use.baseURL!).origin;
const post = (page: Page, info: TestInfo, path: string, data: object) => page.request.post(`/api${path}`, { data, headers: { origin: origin(info) } });

async function openEditor(page: Page, info: TestInfo, suffix: string) {
	await makeUser(page, uniq(`e2e-icons-${suffix}-${info.project.name}@example.test`));
	expect((await post(page, info, '/categories', { name: 'E2E Trips', kind: 'expense', icon: 'plane', color: '#3b82f6' })).ok()).toBe(true);
	await page.goto('/settings?tab=categories');
	await page.getByRole('button', { name: 'Edit E2E Trips' }).click();
	await page.getByRole('button', { name: /Plane/ }).click();
	const dlg = page.getByRole('dialog', { name: 'Choose icon' });
	await expect(dlg).toBeVisible();
	return dlg;
}

test('picker_search_pick_confirm_save_renders_in_the_list', async ({ page }, info) => {
	const dlg = await openEditor(page, info, 'pick');
	await expect(dlg.getByRole('status')).toHaveText('148 icons in 12 groups');
	if (info.project.name === 'mobile') {
		// 7 columns at 390 px: count the cells that share the first row's top edge.
		const tops = await dlg.getByRole('radio').evaluateAll((els) => els.slice(0, 20).map((e) => Math.round(e.getBoundingClientRect().top)));
		expect(tops.filter((x) => x === tops[0]).length).toBe(7);
	}
	// The current icon is marked; a tap marks another one but nothing is saved yet.
	await expect(dlg.getByRole('radio', { name: 'Plane' })).toBeChecked();
	await dlg.getByRole('searchbox').fill('train');
	await expect(dlg.getByRole('status')).toHaveText(/^\d+ results? for «train»$/);
	const train = dlg.getByRole('radio', { name: 'Train' });
	// Every cell is at least a 44 px target.
	const box = await train.boundingBox();
	expect(box!.width).toBeGreaterThanOrEqual(43.5);
	expect(box!.height).toBeGreaterThanOrEqual(43.5);
	await train.click();
	await expect(train).toBeChecked();
	const picked = await train.locator('svg').first().innerHTML();
	// Cancel leaves the old icon.
	await dlg.getByRole('button', { name: 'Cancel' }).click();
	await expect(dlg).toBeHidden();
	await expect(page.getByRole('button', { name: /Plane/ })).toBeVisible();
	// Again: pick and confirm.
	await page.getByRole('button', { name: /Plane/ }).click();
	await dlg.getByRole('searchbox').fill('rail');
	await dlg.getByRole('radio', { name: 'Train' }).click();
	await dlg.getByRole('button', { name: 'Use this icon' }).click();
	await expect(dlg).toBeHidden();
	await expect(page.getByRole('button', { name: /Train/ })).toBeVisible();
	await page.getByRole('button', { name: 'Save', exact: true }).click();
	// The form closes only after the PATCH and the reload, so the API read below is not racing the save.
	await expect(page.getByRole('button', { name: 'Edit E2E Trips' })).toBeVisible();
	await expect(page.getByRole('dialog')).toHaveCount(0);
	await expect(page.getByLabel('Name', { exact: true })).toHaveCount(0);
	const cats = (await (await page.request.get('/api/categories')).json()) as { name: string; icon: string }[];
	expect(cats.find((c) => c.name === 'E2E Trips')!.icon).toBe('train-front');
	// The list row draws the same glyph as the picker cell.
	const row = page.getByRole('listitem').filter({ hasText: 'E2E Trips' }).locator('span svg').first();
	expect(await row.innerHTML()).toBe(picked);
});

test('picker_empty_state_and_page_does_not_scroll_sideways', async ({ page }, info) => {
	const dlg = await openEditor(page, info, 'empty');
	await dlg.getByRole('searchbox').fill('zzxq');
	await expect(dlg.getByRole('status')).toHaveText('0 results for «zzxq»');
	await expect(dlg.getByText('No results for «zzxq»')).toBeVisible();
	await dlg.getByRole('button', { name: 'Clear search' }).click();
	await expect(dlg.getByRole('status')).toHaveText('148 icons in 12 groups');
	const scroll = await dlg.evaluate((d) => ({ page: document.documentElement.scrollWidth <= window.innerWidth, dialog: d.scrollWidth <= d.clientWidth }));
	expect(scroll).toEqual({ page: true, dialog: true });
	// Arrows move focus between icons; Escape closes without changing anything and focus returns to the field.
	await dlg.getByRole('radio', { name: 'Plane' }).focus();
	const before = await page.evaluate(() => document.activeElement?.getAttribute('data-icon'));
	await page.keyboard.press('ArrowRight');
	expect(await page.evaluate(() => document.activeElement?.getAttribute('data-icon'))).not.toBe(before);
	await page.keyboard.press('Escape');
	await expect(dlg).toBeHidden();
	await expect(page.getByRole('button', { name: /Plane/ })).toBeFocused();
	await expect(page.getByRole('button', { name: /Plane/ })).toBeVisible();
});
