import { expect, test, type Page, type TestInfo } from '@playwright/test';
import { crAt, crToday, makeUser, uniq } from './helpers';

const origin = (info: TestInfo) => new URL(info.project.use.baseURL!).origin;
const call = async (page: Page, info: TestInfo, path: string, data: object) => {
	const response = await page.request.post(path, { data, headers: { origin: origin(info) } });
	expect(response.ok(), await response.text()).toBe(true);
	return response.json() as Promise<{ id: string }>;
};
const nextMonthDay = () => {
	const [year, month] = crToday().split('-').map(Number);
	return new Date(Date.UTC(year, month, 15)).toISOString().slice(0, 10);
};

// The three summary cards of the Balance tab: end balance, next month's incomes and expenses.
async function seed(page: Page, info: TestInfo, tag: string, balance: string, amount: string) {
	await makeUser(page, uniq(`e2e-planning-cards-${tag}-${info.project.name}@example.test`));
	const account = await call(page, info, '/api/accounts', { name: 'E2E Cards', currency: 'CRC', type: 'bank', initial_balance: balance });
	const expense = await call(page, info, '/api/categories', { name: 'E2E Out', kind: 'expense' });
	const income = await call(page, info, '/api/categories', { name: 'E2E In', kind: 'income' });
	for (const [kind, category] of [['expense', expense], ['income', income]] as const)
		await call(page, info, '/api/entries', { kind, amount, account_id: account.id, category_id: category.id, description: 'E2E next month', occurred_at: crAt('00:10', nextMonthDay()), idempotency_key: crypto.randomUUID() });
}

const cards = (page: Page) => page.locator('dl dd.num');

test('planning_cards_show_the_whole_amount', async ({ page }, info) => {
	// 9 999 999 999.99 positive and negative: each of the three cards must show it whole.
	for (const [tag, balance] of [['pos', '9999999999.99'], ['neg', '-9999999999.99']]) {
		await seed(page, info, tag, balance, '9999999999.99');
		for (const width of [320, 390, 1440]) {
			await page.setViewportSize({ width, height: 900 });
			await page.goto('/planning');
			await expect(cards(page)).toHaveCount(3);
			await expect(cards(page).first()).toContainText('9,999,999,999.99');
			if (process.env.FIX_SHOTS && width !== 1440) await page.locator('dl').screenshot({ path: `${process.env.FIX_SHOTS}/planning-cards-${tag}-${width}-${process.env.FIX_TAG}.png` });
			const over = await cards(page).evaluateAll((all) => all.map((e) => Math.max(0, e.scrollWidth - e.clientWidth)));
			expect.soft(over, `${tag} at ${width}px: how far each card amount overflows its card`).toEqual([0, 0, 0]);
			expect(await page.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth), `${tag} ${width}px page scrolls sideways`).toBe(true);
		}
	}
});

test('planning_cards_keep_three_columns_for_short_amounts', async ({ page }, info) => {
	await seed(page, info, 'short', '1234.00', '500');
	for (const width of [390, 1440]) {
		await page.setViewportSize({ width, height: 900 });
		await page.goto('/planning');
		await expect(cards(page)).toHaveCount(3);
		const tops = await cards(page).evaluateAll((all) => all.map((e) => Math.round(e.getBoundingClientRect().top)));
		expect(new Set(tops).size, `short amounts at ${width}px stay on one row`).toBe(1);
		expect(await cards(page).first().evaluate((e) => getComputedStyle(e).fontSize)).toBe(width < 640 ? '15px' : '18px');
	}
});
