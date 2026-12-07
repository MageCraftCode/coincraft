import { expect, test, type Locator, type Page, type TestInfo } from '@playwright/test';
import { crAt, makeUser, uniq } from './helpers';

const BIG = '999999999.99';
const SHOTS = process.env.AMOUNT_SHOTS;

async function post(page: Page, info: TestInfo, path: string, data: object) {
	const response = await page.request.post(path, { data, headers: { origin: new URL(info.project.use.baseURL!).origin } });
	expect(response.ok(), await response.text()).toBe(true);
	return response.json() as Promise<{ id: string }>;
}

async function setup(page: Page, info: TestInfo, tag: string) {
	await makeUser(page, uniq(`e2e-amount-${tag}-${info.project.name}@example.test`));
	const account = (name: string, currency: string) => post(page, info, '/api/accounts', { name, currency, type: 'bank', initial_balance: '0' });
	await post(page, info, '/api/categories', { name: 'E2E Food', kind: 'expense' });
	return { a: await account('E2E A', 'CRC'), b: await account('E2E B', 'CRC'), usd: await account('E2E USD', 'USD') };
}

const toggle = (page: Page) => page.locator('header button[aria-controls="accounts-panel"]').locator('visible=true').first();
async function transferForm(page: Page, from: string, to: string) {
	await page.goto('/expenses');
	await toggle(page).click();
	await page.getByRole('dialog', { name: 'Period and accounts' }).getByRole('button', { name: 'Add transfer' }).click();
	const form = page.getByRole('dialog', { name: 'New transfer' });
	await form.getByLabel('From account').selectOption({ label: from });
	await form.getByLabel('To account').selectOption({ label: to });
	return form;
}
async function expenseForm(page: Page) {
	await page.goto('/expenses');
	await page.getByRole('button', { name: 'New entry' }).click();
	return page.getByRole('dialog', { name: 'New expense' });
}

/** The formatted face (the aria-hidden spans) must fit its box, and no ancestor up to the page may clip or scroll it. */
async function expectFits(page: Page, field: Locator, pageScroll = 0) {
	const row = field.locator('xpath=ancestor::*[@data-testid="amount-row"][1]');
	const fits = await row.evaluate((r) => {
		const spans = [...r.querySelectorAll('[aria-hidden="true"]')].filter((e) => e.children.length || e.textContent);
		const box = spans[0].parentElement!;
		const text = box.getBoundingClientRect();
		const out = [];
		for (let e: HTMLElement | null = box.parentElement; e; e = e.parentElement) {
			const b = e.getBoundingClientRect();
			if (text.right > b.right + 0.5 && getComputedStyle(e).overflowX !== 'visible') out.push(e.tagName);
		}
		const own = box.scrollWidth <= box.clientWidth + 0.5 && spans.every((s) => s.scrollWidth <= s.clientWidth + 0.5);
		const wrapper = box.parentElement!;
		return { own, clippedBy: out, inside: text.right <= wrapper.getBoundingClientRect().right + 0.5 && text.left >= wrapper.getBoundingClientRect().left - 0.5 };
	});
	expect(fits).toEqual({ own: true, clippedBy: [], inside: true });
	const [scroll, client, wide] = await page.evaluate(() => [
		document.documentElement.scrollWidth,
		document.documentElement.clientWidth,
		[...document.querySelectorAll('body *')].filter((e) => e.getBoundingClientRect().right > document.documentElement.clientWidth + 0.5).slice(0, 4).map((e) => `${e.tagName}.${String(e.className).slice(0, 60)}`).join(' | ')
	] as const);
	expect(scroll, `page scroll width at client width ${client}; past the edge: ${wide}`).toBeLessThanOrEqual(Math.max(client, pageScroll));
}
const rowOf = (form: Locator, label: string) => form.getByLabel(label, { exact: true });
const fontSize = (field: Locator) => field.locator('xpath=ancestor::*[@data-testid="amount-row"][1]//*[@aria-hidden="true"]').first().evaluate((e) => getComputedStyle(e).fontSize);
const height = (field: Locator) => field.locator('xpath=ancestor::*[@data-testid="amount-row"][1]').evaluate((e) => e.getBoundingClientRect().height);
const shot = (page: Page, info: TestInfo, form: Locator, name: string) => (SHOTS ? form.screenshot({ path: `${SHOTS}/${name}-${info.project.name}.png` }) : Promise.resolve());

for (const [name, open, labels] of [
	['transfer one amount', (p: Page) => transferForm(p, 'E2E A · CRC', 'E2E B · CRC'), ['Amount']],
	['transfer two amounts', (p: Page) => transferForm(p, 'E2E A · CRC', 'E2E USD · USD'), ['Amount', 'Amount received']],
	['expense', expenseForm, ['Amount']]
] as const) {
	test(`amount_fits_${name.replaceAll(' ', '_')}`, async ({ page }, info) => {
		await setup(page, info, name.replaceAll(' ', ''));
		const form = await open(page);
		const first = rowOf(form, labels[0]);
		await first.fill('1234');
		const shortSize = await fontSize(first);
		const shortHeight = await height(first);
		expect(shortSize).toBe(name === 'transfer two amounts' ? '30px' : '36px');
		await shot(page, info, form, `${name.replaceAll(' ', '-')}-short`);
		// Last filled = the active field, whose border (and so the row height) is the one measured before.
		for (const label of [...labels].reverse()) {
			await rowOf(form, label).fill(BIG);
			await expectFits(page, rowOf(form, label));
		}
		expect(await height(first)).toBe(shortHeight);
		await shot(page, info, form, `${name.replaceAll(' ', '-')}-999`);
		await first.fill('1234');
		expect(await fontSize(first)).toBe(shortSize);
	});
}

test('amount_fits_edit_transfer_and_widths', async ({ page }, info) => {
	const { a, b, usd } = await setup(page, info, 'edit');
	const send = (to: string, amountTo?: string) => post(page, info, '/api/transfers', { from_account: a.id, to_account: to, amount: BIG, amount_to: amountTo, occurred_at: crAt('00:10'), description: 'E2E move', idempotency_key: crypto.randomUUID() });
	await send(b.id);
	await send(usd.id, BIG);
	for (const [leg, labels] of [[/E2E A ⇄ E2E B/, ['Amount']], [/E2E A ⇄ E2E USD/, ['Amount', 'Amount received']]] as const) {
		for (const width of [320, 390, 1023, 1024, 1100, 1440]) {
			await page.setViewportSize({ width, height: 900 });
			await page.goto('/expenses');
			// The top bar already overflows the page at 1024 px without any form; the form must not add to it.
			await expect(page.getByRole('button', { name: leg }).first()).toBeVisible();
			const before = await page.evaluate(() => document.documentElement.scrollWidth);
			await page.getByRole('button', { name: leg }).first().click();
			const form = page.getByRole('dialog', { name: 'Edit transfer' });
			for (const label of labels) await expectFits(page, rowOf(form, label), before);
		}
	}
});
