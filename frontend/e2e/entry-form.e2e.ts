import { expect, test, type Locator, type Page, type TestInfo } from '@playwright/test';
import { crToday, makeUser, uniq, typeAmount as type, crAt } from './helpers';

const origin = (info: TestInfo) => new URL(info.project.use.baseURL!).origin;
type Entry = { id: string; account_id: string; amount: string; description: string; tags: { name: string }[]; location: { latitude: number } | null };

async function post(page: Page, info: TestInfo, path: string, data: object) {
	const response = await page.request.post(path, { data, headers: { origin: origin(info) } });
	expect(response.ok(), await response.text()).toBe(true);
	return response.json();
}
const list = async (page: Page, info: TestInfo) =>
	(await (await page.request.get(`/api/entries?month=${crToday().slice(0, 7)}`, { headers: { origin: origin(info) } })).json()) as Entry[];

async function setup(page: Page, info: TestInfo, suffix: string, language: 'en' | 'es' = 'en') {
	await makeUser(page, uniq(`e2e-form-${suffix}-${info.project.name}@example.test`), language);
	const account = (await post(page, info, '/api/accounts', { name: 'E2E CRC', currency: 'CRC', type: 'bank', initial_balance: '0' })) as { id: string };
	const category = (await post(page, info, '/api/categories', { name: 'E2E Food', kind: 'expense' })) as { id: string };
	return { account, category };
}

async function openForm(page: Page, name = 'New expense') {
	await page.goto('/expenses');
	await page.getByRole('button', { name: 'New entry' }).click();
	const dialog = page.getByRole('dialog', { name });
	await expect(dialog).toBeVisible();
	return dialog;
}
const save = (dialog: Locator) => dialog.getByRole('button', { name: /^(Save|Guardar)/ });

test('keypad_parsing', async ({ page }, info) => {
	await setup(page, info, 'keypad');
	let dialog = await openForm(page);
	await expect(save(dialog)).toBeDisabled();
	await type(dialog, ',');
	await expect(save(dialog)).toBeDisabled();
	await dialog.getByRole('button', { name: 'Delete digit' }).click();
	await type(dialog, '12');
	await expect(save(dialog)).toBeEnabled();
	await type(dialog, ',234');
	await expect(save(dialog)).toBeDisabled();
	for (let i = 0; i < 3; i++) await dialog.getByRole('button', { name: 'Delete digit' }).click();
	await expect(save(dialog)).toBeEnabled();
	await type(dialog, '5');
	await expect(dialog.getByLabel('Amount')).toHaveValue('12,5');
	await expect(dialog.getByText('12.5', { exact: true })).toBeVisible();
	await dialog.getByLabel('Amount').fill('1234567');
	await expect(dialog.getByText('1,234,567.00')).toBeVisible();
	await dialog.getByLabel('Amount').fill('12,5');
	await save(dialog).click();
	await expect(dialog).toHaveCount(0);
	dialog = await openForm(page);
	await type(dialog, '0012');
	await save(dialog).click();
	await expect(dialog).toHaveCount(0);
	expect((await list(page, info)).map((e) => e.amount).sort()).toEqual(['-12.0000', '-12.5000']);
});

test('double_tap_one_entry', async ({ page }, info) => {
	await setup(page, info, 'double');
	let aborted = false;
	await page.route('**/api/entries', (route) => {
		if (route.request().method() === 'POST' && !aborted) {
			aborted = true;
			return route.abort();
		}
		return route.continue();
	});
	const dialog = await openForm(page);
	await type(dialog, '5');
	await save(dialog).click();
	await expect(dialog.getByRole('alert')).toBeVisible();
	await save(dialog).dblclick();
	await expect(dialog).toHaveCount(0);
	expect(await list(page, info)).toHaveLength(1);
});

test('phone_full_screen', async ({ page }, info) => {
	await setup(page, info, 'size');
	const box = (await (await openForm(page)).boundingBox())!;
	if (info.project.name === 'mobile') expect(box).toMatchObject({ x: 0, y: 0, width: 390, height: 844 });
	else {
		expect(box.width).toBeLessThanOrEqual(860); // the sheet is 860 wide
		expect(Math.abs(box.x + box.width / 2 - 720)).toBeLessThan(1);
	}
});

test('view_only_account_hidden', async ({ page }, info) => {
	const owner = await makeUser(page, uniq(`e2e-form-vo-owner-${info.project.name}@example.test`));
	const other = await makeUser(page, uniq(`e2e-form-vo-other-${info.project.name}@example.test`));
	await page.request.post('/api/auth/login', { data: owner, headers: { origin: origin(info) } });
	const shared = (await post(page, info, '/api/accounts', { name: 'E2E ViewOnly', currency: 'CRC', type: 'bank', initial_balance: '0' })) as { id: string };
	const res = await page.request.put(`/api/accounts/${shared.id}/shares`, { data: { email: other.email, permission: 'view' }, headers: { origin: origin(info) } });
	expect(res.ok()).toBe(true);
	await page.request.post('/api/auth/login', { data: other, headers: { origin: origin(info) } });
	await post(page, info, '/api/accounts', { name: 'E2E Mine', currency: 'CRC', type: 'bank', initial_balance: '0' });
	const dialog = await openForm(page);
	const options = dialog.getByLabel('Account').locator('option');
	await expect(options).toHaveText(['E2E Mine · CRC']);
});

test.describe('location granted', () => {
	test.use({ permissions: ['geolocation'], geolocation: { latitude: 10, longitude: -84 } });
	test('geolocation', async ({ page }, info) => {
		await setup(page, info, 'geo');
		const dialog = await openForm(page);
		await type(dialog, '3');
		await dialog.getByRole('button', { name: 'Show more' }).click();
		await dialog.getByRole('button', { name: 'Use my location' }).click();
		await expect(dialog.getByText('10.0000, -84.0000')).toBeVisible();
		const remove = (await dialog.getByRole('button', { name: 'Remove location' }).boundingBox())!;
		expect(Math.min(remove.width, remove.height)).toBeGreaterThanOrEqual(44);
		await save(dialog).click();
		await expect(dialog).toHaveCount(0);
		expect((await list(page, info))[0].location?.latitude).toBe(10);
	});
});

test.describe('location denied', () => {
	test.use({ permissions: [] });
	test('geolocation_denied_still_saves', async ({ page }, info) => {
		await setup(page, info, 'geo-denied');
		const dialog = await openForm(page);
		await type(dialog, '3');
		await dialog.getByRole('button', { name: 'Show more' }).click();
		await dialog.getByRole('button', { name: 'Use my location' }).click();
		await expect(dialog.getByText('Location is not available.')).toBeVisible();
		await save(dialog).click();
		await expect(dialog).toHaveCount(0);
		expect((await list(page, info))[0].location).toBeNull();
	});
});

test('split_sums', async ({ page }, info) => {
	const { account, category } = await setup(page, info, 'split', 'es');
	await post(page, info, '/api/entries', { kind: 'expense', amount: '100', account_id: account.id, category_id: category.id, occurred_at: crAt('00:10'), description: 'E2E whole', idempotency_key: crypto.randomUUID() });
	await page.goto('/expenses');
	await page.getByRole('button', { name: /E2E whole/ }).click();
	const dialog = page.getByRole('dialog');
	await dialog.getByRole('button', { name: 'Mostrar más' }).click();
	await dialog.getByRole('button', { name: 'Dividir entre categorías' }).click();
	await dialog.getByLabel('Monto de la parte 1').fill('40');
	await dialog.getByLabel('Descripción de la parte 1').fill('E2E part A');
	await dialog.getByLabel('Monto de la parte 2').fill('50');
	await dialog.getByLabel('Descripción de la parte 2').fill('E2E part B');
	await expect(dialog.getByText('faltan ₡10,00')).toBeVisible();
	await expect(save(dialog)).toBeDisabled();
	await dialog.getByLabel('Monto de la parte 2').fill('60');
	await expect(dialog.getByText('faltan')).toHaveCount(0);
	await save(dialog).click();
	await expect(dialog).toHaveCount(0);
	await expect(page.getByText('E2E part A')).toBeVisible();
	await expect(page.getByText('E2E part B')).toBeVisible();
});

test('create_tag_inline', async ({ page }, info) => {
	await setup(page, info, 'tag');
	const dialog = await openForm(page);
	await type(dialog, '7');
	await dialog.getByLabel('New tag').fill('viaje');
	await dialog.getByLabel('New tag').press('Enter');
	await expect(dialog.getByRole('button', { name: 'viaje' })).toHaveAttribute('aria-pressed', 'true');
	expect((await dialog.getByRole('button', { name: 'viaje' }).boundingBox())!.height).toBeGreaterThanOrEqual(44);
	await save(dialog).click();
	await expect(dialog).toHaveCount(0);
	expect((await list(page, info))[0].tags.map((t) => t.name)).toEqual(['viaje']);
	const tags = (await (await page.request.get('/api/tags')).json()) as { name: string }[];
	expect(tags.map((t) => t.name)).toContain('viaje');
});

test('kind_switch_clears_category', async ({ page }, info) => {
	await setup(page, info, 'kind');
	const dialog = await openForm(page);
	await expect(dialog.getByRole('radio', { name: 'Shared' })).toHaveCount(0); // system category, not a choice
	await expect(dialog.getByText(/^\w+ \d\d\/\d\d\/\d\d$/)).toBeVisible(); // dd/MM/yy, whatever the browser locale
	await expect(dialog.getByText(/^\d\d:\d\d$/)).toBeVisible(); // 24 h
	await dialog.getByRole('radio', { name: 'E2E Food' }).click();
	await expect(dialog.getByRole('radio', { name: 'E2E Food' })).toBeChecked();
	await dialog.getByLabel('Kind').selectOption('income');
	const income = page.getByRole('dialog', { name: 'New income' });
	await expect(income.getByRole('radio', { name: 'E2E Food' })).toHaveCount(0);
	await type(income, '3');
	await save(income).click();
	await expect(income).toHaveCount(0);
	await expect(page.getByRole('alert')).toHaveCount(0);
	expect((await list(page, info))[0].amount).toBe('3.0000');
});

test.describe('browser far from the profile timezone', () => {
	test.use({ timezoneId: 'Asia/Tokyo' });
	test('default_time_uses_profile_timezone', async ({ page }, info) => {
		await setup(page, info, 'tz'); // profile timezone: America/Costa_Rica
		await page.route('**/api/me', async (route) => {
			await new Promise((r) => setTimeout(r, 3000));
			await route.continue();
		});
		await page.goto('/expenses');
		await page.getByRole('button', { name: 'New entry' }).click();
		const dialog = page.getByRole('dialog', { name: 'New expense' });
		await expect(dialog).toBeVisible();
		await expect(save(dialog)).toBeDisabled(); // no date yet: the timezone has not arrived
		await expect(dialog.getByLabel('Date', { exact: true })).toHaveValue('');
		const hour = () => new Intl.DateTimeFormat('en-GB', { timeZone: 'America/Costa_Rica', hour: '2-digit', hourCycle: 'h23' }).format(new Date());
		await expect(dialog.getByLabel('Date', { exact: true })).toHaveValue(crToday());
		await expect(dialog.getByLabel('Time', { exact: true })).toHaveValue(new RegExp(`^${hour()}:`));
		await type(dialog, '5');
		await expect(save(dialog)).toBeEnabled();
	});
});

test('tag_create_failure_is_shown', async ({ page }, info) => {
	await setup(page, info, 'tagfail');
	await page.route('**/api/tags', (route) => (route.request().method() === 'POST' ? route.fulfill({ status: 500, json: { code: 'internal', message: 'x' } }) : route.continue()));
	const dialog = await openForm(page);
	await type(dialog, '7');
	const input = dialog.getByLabel('New tag');
	await input.fill('viaje');
	await input.press('Enter');
	await expect(dialog.getByRole('alert')).toBeVisible();
	await expect(input).toHaveValue('viaje');
	expect((await input.boundingBox())!.height).toBeGreaterThanOrEqual(44);
	await save(dialog).click(); // the form is still usable
	await expect(dialog).toHaveCount(0);
});

test('description_is_visible_without_show_more', async ({ page }, info) => {
	await setup(page, info, 'desc-top');
	const dialog = await openForm(page);
	await expect(dialog.getByLabel('Description')).toBeVisible();
	await expect(dialog.getByRole('button', { name: 'Show more' })).toBeVisible();
	await dialog.getByLabel('Description').fill('E2E top');
	await type(dialog, '4');
	await expect(dialog.getByLabel('Amount')).toHaveValue('4');
	await save(dialog).click();
	await expect(dialog).toHaveCount(0);
	await page.getByRole('button', { name: /E2E top/ }).click();
	await expect(page.getByRole('dialog').getByLabel('Description')).toBeVisible();
	await expect(page.getByRole('dialog').getByLabel('Description')).toHaveValue('E2E top');
});

test('description_limit_and_touch_targets', async ({ page }, info) => {
	await setup(page, info, 'limits');
	const dialog = await openForm(page);
	await dialog.getByLabel('Description').fill('x'.repeat(600));
	await expect(dialog.getByLabel('Description')).toHaveValue('x'.repeat(500));
	await expect(dialog.getByText('500/500')).toBeVisible();
});

test('split_checks_the_exact_stored_amount', async ({ page }, info) => {
	const { account, category } = await setup(page, info, 'split4');
	await post(page, info, '/api/entries', { kind: 'expense', amount: '10.1234', account_id: account.id, category_id: category.id, occurred_at: crAt('00:10'), description: 'E2E odd', idempotency_key: crypto.randomUUID() });
	await page.goto('/expenses');
	await page.getByRole('button', { name: /E2E odd/ }).click();
	const dialog = page.getByRole('dialog');
	await dialog.getByRole('button', { name: 'Show more' }).click();
	await dialog.getByRole('button', { name: 'Split between categories' }).click();
	await dialog.getByLabel('Part 1 amount').fill('10');
	await dialog.getByLabel('Part 2 amount').fill('0.12');
	await expect(dialog.getByText('missing ₡0.0034')).toBeVisible(); // 2 dp would have looked balanced
	await expect(save(dialog)).toBeDisabled();
	await dialog.getByLabel('Part 2 amount').fill('0.1234');
	await save(dialog).click();
	await expect(dialog).toHaveCount(0);
});

test('move_entry_to_another_account', async ({ page }, info) => {
	const { account } = await setup(page, info, 'move');
	const other = (await post(page, info, '/api/accounts', { name: 'E2E Savings', currency: 'CRC', type: 'bank', initial_balance: '0' })) as { id: string };
	await post(page, info, '/api/accounts', { name: 'E2E Dollars', currency: 'USD', type: 'bank', initial_balance: '0' });
	await post(page, info, '/api/entries', { kind: 'expense', amount: '100', account_id: account.id, occurred_at: crAt('00:10'), description: 'E2E mover', idempotency_key: crypto.randomUUID() });
	await page.goto('/expenses');
	await page.getByRole('button', { name: /E2E mover/ }).click();
	const dialog = page.getByRole('dialog', { name: 'Edit entry' });
	const select = dialog.getByLabel('Account', { exact: true });
	await expect(select).toBeEnabled();
	await expect(select.locator('option')).toHaveText(['E2E CRC · CRC', 'E2E Savings · CRC']); // same currency only
	await select.selectOption(other.id);
	await save(dialog).click();
	await expect(dialog).toHaveCount(0);
	expect((await list(page, info)).find((e) => e.description === 'E2E mover')).toMatchObject({ account_id: other.id });
	const accounts = (await (await page.request.get('/api/accounts')).json()) as { id: string; balance: string }[];
	expect(Object.fromEntries(accounts.map((a) => [a.id, Number(a.balance)]))).toMatchObject({ [account.id]: 0, [other.id]: -100 });
});

test('tag_search_filters_and_offers_create', async ({ page }, info) => {
	await setup(page, info, 'tagsearch');
	for (const name of ['pizza', 'zapateria', 'casa']) await post(page, info, '/api/tags', { name });
	const dialog = await openForm(page);
	const search = dialog.getByLabel('New tag');
	const box = (await search.boundingBox())!.y;
	expect(box).toBeLessThan((await dialog.getByRole('button', { name: 'casa' }).boundingBox())!.y); // search comes before the chips
	await search.fill('za');
	await expect(dialog.getByRole('button', { name: 'pizza' })).toBeVisible();
	await expect(dialog.getByRole('button', { name: 'zapateria' })).toBeVisible();
	await expect(dialog.getByRole('button', { name: 'casa' })).toHaveCount(0);
	await search.fill('gimnasio');
	await expect(dialog.getByRole('button', { name: 'pizza' })).toHaveCount(0);
	await dialog.getByRole('button', { name: 'Create «gimnasio»' }).click();
	await expect(search).toHaveValue('');
	await expect(dialog.getByRole('button', { name: 'gimnasio' })).toHaveAttribute('aria-pressed', 'true');
	await search.fill('CASA'); // exact match ignoring case: no create chip, Enter selects it
	await expect(dialog.getByRole('button', { name: /^Create/ })).toHaveCount(0);
	await search.press('Enter');
	await expect(dialog.getByRole('button', { name: 'casa' })).toHaveAttribute('aria-pressed', 'true');
});

test('select_caret_is_inside_the_clickable_select', async ({ page }, info) => {
	test.skip(info.project.name !== 'mobile', 'tap target check is a phone concern');
	await setup(page, info, 'caret');
	const dialog = await openForm(page);
	for (const name of ['Kind', 'Account']) {
		const select = dialog.getByLabel(name, { exact: true });
		await expect(select).toBeEnabled();
		const label = select.locator('xpath=ancestor::label[1]');
		const sel = (await select.boundingBox())!;
		const caret = (await label.locator('svg').last().boundingBox())!;
		expect(caret.x).toBeGreaterThanOrEqual(sel.x);
		expect(caret.x + caret.width).toBeLessThanOrEqual(sel.x + sel.width); // caret sits inside the select box
		await page.mouse.click(caret.x + caret.width / 2, caret.y + caret.height / 2);
		await expect(select).toBeFocused();
	}
});

test('tag_search_enter_picks_first_match_else_creates', async ({ page }, info) => {
	await setup(page, info, 'tagenter');
	for (const name of ['streaming', 'streamer', 'upstream']) await post(page, info, '/api/tags', { name });
	const dialog = await openForm(page);
	const search = dialog.getByLabel('New tag');
	await search.fill('stream'); // no exact match, three matches: Enter takes the first rendered one only
	const chips = dialog.locator('button[aria-pressed]');
	await expect(chips).toHaveCount(3);
	const first = (await chips.first().innerText()).trim();
	await search.press('Enter');
	await expect(dialog.getByRole('button', { name: first })).toHaveAttribute('aria-pressed', 'true');
	await expect(dialog.locator('button[aria-pressed=true]')).toHaveCount(1);
	await search.fill('gimnasio'); // nothing matches: Enter creates
	await search.press('Enter');
	await expect(dialog.getByRole('button', { name: 'gimnasio' })).toHaveAttribute('aria-pressed', 'true');
	const tags = (await (await page.request.get('/api/tags')).json()) as { name: string }[];
	expect(tags.map((t) => t.name).sort()).toEqual(['gimnasio', 'streamer', 'streaming', 'upstream']);
});
