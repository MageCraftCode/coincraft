import { expect, test, type Page, type TestInfo } from '@playwright/test';
import { makeUser, uniq, crAt, planned } from './helpers';

const origin = (info: TestInfo) => new URL(info.project.use.baseURL!).origin;
async function post(page: Page, info: TestInfo, path: string, data: object) {
	const response = await page.request.post(path, { data, headers: { origin: origin(info) } });
	expect(response.ok(), await response.text()).toBe(true);
	return response.json();
}

async function setup(page: Page, info: TestInfo, suffix: string, kind: 'expense' | 'income' = 'expense') {
	await makeUser(page, uniq(`e2e-graphs-${suffix}-${info.project.name}@example.test`));
	const account = (await post(page, info, '/api/accounts', { name: 'E2E graph account', currency: 'CRC', type: 'bank', initial_balance: '0' })) as { id: string };
	const category = async (name: string) => (await post(page, info, '/api/categories', { name, kind })) as { id: string };
	const entry = (category_id: string, amount: string, extra: object = {}) =>
		post(page, info, '/api/entries', { kind, amount, account_id: account.id, category_id, occurred_at: crAt('00:10'), idempotency_key: crypto.randomUUID(), ...extra });
	return { category, entry };
}

test('donut_drilldown_and_reset', async ({ page }, info) => {
	const { category, entry } = await setup(page, info, 'drilldown');
	const food = (await category('E2E Food')).id;
	const other = (await category('E2E Other')).id;
	const tag = (await post(page, info, '/api/tags', { name: 'E2E tag' })) as { id: string };
	const otherTag = (await post(page, info, '/api/tags', { name: 'E2E other tag' })) as { id: string };
	await entry(food, '12', { tag_ids: [tag.id] });
	await entry(other, '8', { tag_ids: [otherTag.id] });
	await page.goto('/graphs/expenses');
	await expect(page.getByTestId('graph-total')).toHaveText('₡20.00');
	const legend = page.getByRole('list', { name: /Categories|Categorías/ });
	await legend.getByRole('button', { name: /E2E Food/ }).click();
	await expect(page.getByTestId('graph-total')).toHaveText('₡12.00');
	await expect(page.getByRole('img', { name: /Tags/ })).toContainText('E2E tag');
	await expect(page.getByRole('img', { name: /Tags/ })).not.toContainText('E2E other tag');
	await page.getByRole('button', { name: /Reset category/ }).click();
	await expect(page.getByTestId('graph-total')).toHaveText('₡20.00');
});

test('tag_bubbles_area_follows_amount', async ({ page }, info) => {
	const { category, entry } = await setup(page, info, 'bubble-area');
	const food = (await category('E2E Food')).id;
	const large = (await post(page, info, '/api/tags', { name: 'E2E large tag' })) as { id: string };
	const small = (await post(page, info, '/api/tags', { name: 'E2E small tag' })) as { id: string };
	await entry(food, '40', { tag_ids: [large.id] });
	await entry(food, '10', { tag_ids: [small.id] });
	await page.goto('/graphs/expenses');
	const bubbles = page.getByRole('img', { name: /Tags/ }).locator('circle');
	const largeRadius = Number(await bubbles.nth(0).getAttribute('r'));
	const smallRadius = Number(await bubbles.nth(1).getAttribute('r'));
	expect(largeRadius / smallRadius).toBeGreaterThan(1.8);
	expect(largeRadius / smallRadius).toBeLessThan(2.2);
	await expect(page.locator('.sr-only').filter({ hasText: '₡40.00' })).toContainText('₡40.00');
});

test('income_drilldown_and_period_change_reset', async ({ page }, info) => {
	const { category, entry } = await setup(page, info, 'income', 'income');
	await entry((await category('E2E Income')).id, '20');
	await page.goto('/graphs/incomes');
	const legend = page.getByRole('list', { name: /Categories|Categorías/ });
	await legend.getByRole('button', { name: /E2E Income/ }).click();
	await expect(page.getByTestId('graph-total')).toHaveText('₡20.00');
	const panel = page.getByRole('dialog', { name: 'Period and accounts' });
	await page.locator('header button[aria-controls="accounts-panel"]').locator('visible=true').first().click();
	await expect(panel).toBeVisible();
	await panel.getByRole('button', { name: /Previous month/ }).click();
	await expect(page.getByText(/No categories in this period.|No hay categorías en este período./)).toBeVisible();
	await panel.getByRole('button', { name: /Next month/ }).click();
	await expect(page.getByTestId('graph-total')).toHaveText('₡20.00');
	await expect(legend.getByRole('button', { name: /E2E Income/ })).toHaveAttribute('aria-pressed', 'false');
});

test('month_bars_six', async ({ page }, info) => {
	const { category, entry } = await setup(page, info, 'months');
	await entry((await category('E2E Food')).id, '20');
	await page.goto('/graphs/expenses');
	await expect(page.getByTestId('month-bars').getByTestId('month-bar')).toHaveCount(6);
	await expect(page.getByTestId('month-bars').getByTestId('month-bar').last()).toContainText('₡20.00');
});

test('graphs_total_matches_resumen', async ({ page }, info) => {
	const { category, entry } = await setup(page, info, 'summary');
	await entry((await category('E2E Food')).id, '20');
	await page.goto('/');
	const summary = page.locator('p').filter({ hasText: /Spent|Gastado/ });
	await expect(summary).toContainText('₡20.00');
	await page.goto('/graphs/expenses');
	await expect(page.getByTestId('graph-total')).toHaveText('₡20.00');
});

test('graphs_empty_state', async ({ page }, info) => {
	await makeUser(page, uniq(`e2e-graphs-empty-${info.project.name}@example.test`));
	await page.goto('/graphs/expenses');
	await expect(page.getByText(/No categories in this period.|No hay categorías en este período./)).toBeVisible();
});

test('graphs_390_no_hscroll', async ({ page }, info) => {
	const { category, entry } = await setup(page, info, 'width');
	await entry((await category('E2E Food')).id, '20');
	await page.goto('/graphs/expenses');
	expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
});

// Phone shows a list, desktop a table: same data, one visible at a time.
const movs = (page: Page, info: TestInfo) => page.getByTestId(info.project.name === 'desktop' ? 'movs-row' : 'movs-item');
const descriptions = async (page: Page, info: TestInfo) => (await movs(page, info).allInnerTexts()).map((t) => /E2E mov [\w-]+/.exec(t)?.[0]);

async function sortBy(page: Page, info: TestInfo, key: 'date' | 'amount', label: string) {
	if (info.project.name === 'desktop') await page.getByRole('columnheader', { name: label }).getByRole('button').click();
	else await page.getByLabel('Sort by').selectOption(key);
}

test('movements_sort_by_amount_both_directions_and_open_entry', async ({ page }, info) => {
	const { category, entry } = await setup(page, info, 'mov-sort');
	const food = (await category('E2E Food')).id;
	await entry(food, '10', { description: 'E2E mov small' });
	await entry(food, '30', { description: 'E2E mov large' });
	await entry(food, '20', { description: 'E2E mov mid' });
	await page.goto('/graphs/expenses');
	await expect(page.getByTestId('movs-count')).toHaveText('3 expenses');
	await expect(page.getByTestId('movs-total')).toHaveText('₡60.00');
	await sortBy(page, info, 'amount', 'Amount');
	await expect.poll(() => descriptions(page, info)).toEqual(['E2E mov large', 'E2E mov mid', 'E2E mov small']);
	if (info.project.name === 'desktop') {
		await expect(page.getByRole('columnheader', { name: 'Amount' })).toHaveAttribute('aria-sort', 'descending');
		await page.getByRole('columnheader', { name: 'Amount' }).getByRole('button').click();
		await expect(page.getByRole('columnheader', { name: 'Amount' })).toHaveAttribute('aria-sort', 'ascending');
		await expect(page.getByRole('columnheader', { name: 'Date' })).toHaveAttribute('aria-sort', 'none');
	} else await page.getByRole('button', { name: /Order descending/ }).click();
	await expect.poll(() => descriptions(page, info)).toEqual(['E2E mov small', 'E2E mov mid', 'E2E mov large']);
	await movs(page, info).first().getByRole('button', { name: /E2E mov small/ }).click();
	await expect(page.getByRole('dialog', { name: 'Edit entry' })).toBeVisible();
});

test('movements_follow_category_and_tag_selection', async ({ page }, info) => {
	const { category, entry } = await setup(page, info, 'mov-filter');
	const food = (await category('E2E Food')).id;
	const other = (await category('E2E Other')).id;
	const a = (await post(page, info, '/api/tags', { name: 'E2E tag a' })) as { id: string };
	const b = (await post(page, info, '/api/tags', { name: 'E2E tag b' })) as { id: string };
	await entry(food, '12', { description: 'E2E mov food-a', tag_ids: [a.id] });
	await entry(food, '5', { description: 'E2E mov food-b', tag_ids: [b.id] });
	await entry(other, '8', { description: 'E2E mov other' });
	await page.goto('/graphs/expenses');
	await expect(page.getByTestId('movs-count')).toHaveText('3 expenses');
	await page.getByRole('list', { name: /Categories/ }).getByRole('button', { name: /E2E Food/ }).click();
	await expect(page.getByTestId('movs-count')).toHaveText('2 expenses');
	await expect(page.getByTestId('movs-total')).toHaveText('₡17.00');
	await expect(page.getByTestId('graph-total')).toHaveText('₡17.00');
	await page.getByRole('img', { name: /Tags/ }).locator('g', { hasText: 'E2E tag a' }).click();
	await expect(page.getByTestId('movs-count')).toHaveText('1 expense');
	await expect(page.getByTestId('movs-total')).toHaveText('₡12.00');
	await expect.poll(() => descriptions(page, info)).toEqual(['E2E mov food-a']);
	await page.getByRole('button', { name: /Remove filter #E2E tag a/ }).click();
	await expect(page.getByTestId('movs-count')).toHaveText('2 expenses');
	await page.getByRole('button', { name: /Remove filter E2E Food/ }).click();
	await expect(page.getByTestId('movs-count')).toHaveText('3 expenses');
});

test('movements_load_more_pages_of_20', async ({ page }, info) => {
	const { category, entry } = await setup(page, info, 'mov-more');
	const food = (await category('E2E Food')).id;
	for (let i = 0; i < 25; i++) await entry(food, String(i + 1), { description: `E2E mov ${i}` });
	await page.goto('/graphs/expenses');
	await expect(movs(page, info)).toHaveCount(20);
	await expect(page.getByText('Showing 20 of 25')).toBeVisible();
	await page.getByRole('button', { name: 'Load 5 more' }).click();
	await expect(movs(page, info)).toHaveCount(25);
	await expect(page.getByRole('button', { name: /Load .* more/ })).toHaveCount(0);
	await expect(page.getByText('Showing all 25')).toBeVisible();
});

test('movements_empty_state', async ({ page }, info) => {
	await makeUser(page, uniq(`e2e-graphs-movempty-${info.project.name}@example.test`));
	await page.goto('/graphs/expenses');
	await expect(page.getByText('No entries with this filter')).toBeVisible();
	await expect(page.getByTestId('movs-count')).toHaveText('0 expenses');
});

test('movements_show_missing_rate_hint_and_category_click_fetches_once', async ({ page }, info) => {
	const { category, entry } = await setup(page, info, 'mov-hint');
	const food = (await category('E2E Food')).id;
	const tag = (await post(page, info, '/api/tags', { name: 'E2E tag a' })) as { id: string };
	await entry(food, '12', { description: 'E2E mov a', tag_ids: [tag.id] });
	const other = (await category('E2E Other')).id;
	await entry(other, '8', { description: 'E2E mov b' });
	// The API counts what it could not convert; the page must say so under the table.
	await page.route(/\/api\/graphs\?/, async (route) => {
		const response = await route.fetch();
		await route.fulfill({ response, json: { ...(await response.json()), missing_rate: 2 } });
	});
	await page.goto('/graphs/expenses');
	await expect(page.getByTestId('movs-no-rate')).toContainText('2 entries without an exchange rate');
	await page.getByRole('list', { name: /Categories/ }).getByRole('button', { name: /E2E Food/ }).click();
	// the period-wide count says nothing about a narrowed table: hidden while a filter is on
	await expect(page.getByTestId('movs-no-rate')).toHaveCount(0);
	await page.getByRole('img', { name: /Tags/ }).locator('g', { hasText: 'E2E tag a' }).click();
	await expect(page.getByTestId('movs-count')).toHaveText('1 expense');
	const fetches: string[] = [];
	page.on('request', (r) => r.url().includes('/api/graphs/entries') && fetches.push(r.url()));
	await page.getByRole('list', { name: /Categories/ }).getByRole('button', { name: /E2E Other/ }).click();
	await expect(page.getByTestId('movs-count')).toHaveText('1 expense');
	await page.waitForTimeout(500);
	expect(fetches).toHaveLength(1);
	expect(fetches[0]).not.toContain('tag=');
});

test('list_donut_colors_match_graphs', async ({ page }, info) => {
	test.skip(info.project.name !== 'desktop', 'the donut is only on the desktop layout');
	const { category, entry } = await setup(page, info, 'list-colors');
	const food = (await category('E2E Food')).id;
	const other = (await category('E2E Other')).id;
	await entry(food, '12');
	await entry(other, '8');
	const dot = (name: string) => page.locator('li').filter({ hasText: name }).locator('span.rounded-full').first().evaluate((e) => getComputedStyle(e).backgroundColor);
	const strokes = () => page.locator('svg circle[stroke-width="26"][fill="none"]').evaluateAll((els) => els.map((e) => e.getAttribute('stroke')).filter((s) => !s!.startsWith('var(')));
	await page.goto('/graphs/expenses');
	await expect(page.getByTestId('graph-total')).toHaveText('₡20.00');
	const graphs = await strokes();
	const otherInGraphs = await dot('E2E Other');
	await page.goto('/expenses');
	await expect(page.locator('svg circle[stroke-width="26"][fill="none"]').first()).toBeVisible();
	const list = await strokes();
	expect(list).toHaveLength(2);
	expect(list[0]).not.toBe(list[1]);
	expect(list).toEqual(graphs);
	expect(await dot('E2E Other')).toBe(otherInGraphs);
});

test('uncolored_categories_never_red_or_green', async ({ page }, info) => {
	test.skip(info.project.name !== 'desktop', 'the donut is only on the desktop layout');
	for (const kind of ['expense', 'income'] as const) {
		const { category, entry } = await setup(page, info, `no-red-green-${kind}`, kind);
		for (const name of ['E2E A', 'E2E B', 'E2E C', 'E2E D', 'E2E E']) await entry((await category(name)).id, '10');
		const seen: string[][] = [];
		for (const path of [`/${kind}s`, `/graphs/${kind}s`]) {
			await page.goto(path);
			await expect(page.locator('svg circle[stroke-width="26"][fill="none"]').first()).toBeVisible();
			const strokes = await page.locator('svg circle[stroke-width="26"][fill="none"]').evaluateAll((els) => els.map((e) => e.getAttribute('stroke')!).filter((s) => !s.startsWith('var(')));
			expect(strokes).toHaveLength(5);
			for (const hex of strokes) {
				const [r, g, b] = hex.match(/[0-9a-f]{2}/gi)!.map((h) => parseInt(h, 16) / 255);
				const max = Math.max(r, g, b), d = max - Math.min(r, g, b);
				const hue = (((max === r ? ((g - b) / d) % 6 : max === g ? (b - r) / d + 2 : (r - g) / d + 4) * 60) + 360) % 360;
				expect(hue < 15 || hue >= 345 || (hue >= 70 && hue <= 170), `${path} ${hex} hue ${hue}`).toBe(false);
			}
			seen.push(strokes);
		}
		expect(seen[0]).toEqual(seen[1]);
	}
});

// Holds, fails or instantly answers both graph requests (the totals and the Movements list).
async function controlGraphs(page: Page) {
	const mode = { value: 'pass' as 'pass' | 'delay' | 'fail' | 'fast' };
	const seen = new Map<string, Buffer>();
	await page.route(/\/api\/graphs(\/entries)?\?/, async (route) => {
		const url = route.request().url();
		if (mode.value === 'fail') return route.fulfill({ status: 500, contentType: 'application/json', body: '{"error":"internal"}' });
		// fast: answer from a body recorded earlier, so it never depends on real server speed
		if (mode.value === 'fast' && seen.has(url)) return route.fulfill({ status: 200, contentType: 'application/json', body: seen.get(url) });
		if (mode.value === 'delay') await new Promise((resolve) => setTimeout(resolve, 1200));
		const response = await route.fetch();
		seen.set(url, await response.body());
		return route.fulfill({ response });
	});
	return mode;
}

async function twoCategories(page: Page, info: TestInfo, suffix: string) {
	const { category, entry } = await setup(page, info, suffix);
	await entry((await category('E2E Food')).id, '12');
	await entry((await category('E2E Other')).id, '8');
	const mode = await controlGraphs(page);
	await page.goto('/graphs/expenses');
	const total = page.getByTestId('graph-total');
	await expect(total).toHaveText('₡20.00');
	await page.getByRole('list', { name: /Categories|Categorías/ }).getByRole('button', { name: /E2E Food/ }).click();
	await expect(total).toHaveText('₡12.00');
	return { mode, total };
}

// Shorter than the 1200 ms delay: the old total must already be gone while the response is still pending.
const STALE = { timeout: 600 };
const LOADING = /Loading|Cargando/;

test('graphs_reset_category_hides_previous_total_while_loading', async ({ page }, info) => {
	const { mode, total } = await twoCategories(page, info, 'stale-reset');
	mode.value = 'delay';
	await page.getByRole('button', { name: /Reset category/ }).click();
	await expect(total).toBeHidden(STALE);
	await expect(page.getByTestId('movs-total')).toBeHidden(STALE);
	await expect(page.locator('[aria-busy="true"]').getByRole('status').filter({ hasText: LOADING }).first()).toBeVisible();
	await expect(total).toHaveText('₡20.00');
	await expect(total).toBeVisible();
	await expect(page.getByTestId('movs-total')).toBeVisible();
});

test('graphs_failed_request_shows_error_and_retry', async ({ page }, info) => {
	const { mode, total } = await twoCategories(page, info, 'stale-fail');
	mode.value = 'fail';
	await page.getByRole('button', { name: /Reset category/ }).click();
	const retry = page.getByRole('button', { name: /^(Retry|Reintentar)$/ });
	const retryMovements = page.getByRole('button', { name: /^(Retry movements|Reintentar movimientos)$/ });
	await expect(retry).toBeVisible();
	await expect(retryMovements).toBeVisible();
	await expect(page.getByRole('alert')).toHaveCount(2);
	await expect(total).toBeHidden(STALE);
	await expect(page.getByTestId('movs-total')).toBeHidden(STALE);
	mode.value = 'delay';
	await retry.click();
	await expect(retry).toBeFocused();
	mode.value = 'pass';
	await expect(total).toHaveText('₡20.00');
	await retryMovements.click();
	await expect(page.getByTestId('movs-total')).toHaveText('₡20.00');
	await expect(page.getByRole('alert')).toHaveCount(0);
});

test('graphs_period_change_hides_previous_total_while_loading', async ({ page }, info) => {
	const { mode, total } = await twoCategories(page, info, 'stale-period');
	await page.getByRole('button', { name: /Reset category/ }).click();
	await expect(total).toHaveText('₡20.00');
	await page.locator('header button[aria-controls="accounts-panel"]').locator('visible=true').first().click();
	const panel = page.getByRole('dialog', { name: 'Period and accounts' });
	mode.value = 'delay';
	await panel.getByRole('button', { name: /Previous month/ }).click();
	await expect(total).toBeHidden(STALE);
	await expect(page.getByText(/No categories in this period.|No hay categorías en este período./)).toBeVisible();
});

test('graphs_hidden_account_hides_previous_total_while_loading', async ({ page }, info) => {
	const { category, entry } = await setup(page, info, 'stale-accounts');
	const food = (await category('E2E Food')).id;
	await entry(food, '20');
	const second = (await post(page, info, '/api/accounts', { name: 'E2E second account', currency: 'CRC', type: 'bank', initial_balance: '0' })) as { id: string };
	await entry(food, '5', { account_id: second.id });
	const mode = await controlGraphs(page);
	await page.goto('/graphs/expenses');
	const total = page.getByTestId('graph-total');
	await expect(total).toHaveText('₡25.00');
	await page.locator('header button[aria-controls="accounts-panel"]').locator('visible=true').first().click();
	mode.value = 'delay';
	await page.getByRole('dialog', { name: 'Period and accounts' }).getByRole('switch', { name: 'Include E2E second account' }).first().click();
	await expect(total).toBeHidden(STALE);
	await expect(total).toHaveText('₡20.00');
});

test('graphs_show_planned_hides_previous_total_while_loading', async ({ page }, info) => {
	const { mode, total } = await twoCategories(page, info, 'stale-planned');
	mode.value = 'delay';
	await planned(page, 'flip');
	await expect(total).toBeHidden(STALE);
	await expect(total).toBeVisible();
});

test('graphs_fast_response_never_shows_the_loader', async ({ page }, info) => {
	const { mode, total } = await twoCategories(page, info, 'stale-fast');
	await page.getByRole('button', { name: /Reset category/ }).click();
	await expect(total).toHaveText('₡20.00');
	await page.getByRole('list', { name: /Categories|Categorías/ }).getByRole('button', { name: /E2E Food/ }).click();
	await expect(total).toHaveText('₡12.00');
	mode.value = 'fast';
	await page.evaluate(() => {
		(window as unknown as { seen: number }).seen = 0;
		new MutationObserver(() => {
			if ([...document.querySelectorAll('[aria-busy="true"] [role="status"]')].some((e) => /Loading|Cargando/.test(e.textContent ?? ''))) (window as unknown as { seen: number }).seen++;
		}).observe(document.body, { childList: true, subtree: true, attributes: true });
	});
	await page.getByRole('button', { name: /Reset category/ }).click();
	await expect(total).toHaveText('₡20.00');
	expect(await page.evaluate(() => (window as unknown as { seen: number }).seen)).toBe(0);
});
