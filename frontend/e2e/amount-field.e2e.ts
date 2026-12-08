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

/** The formatted face (the aria-hidden spans) must fit its box, sit on one line (unless `wraps`), stay inside its row and show every digit; no ancestor may clip it and the page must not scroll sideways. */
async function expectFits(page: Page, field: Locator, expected: string, wraps = false) {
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
		const wrapper = box.parentElement!.getBoundingClientRect();
		const face = wrapper;
		// A wrapped span still has scrollWidth == clientWidth, so count the lines: the rects of the digits' text.
		const digits = spans[1];
		// Rects of the text nodes only (a range over the element would also report the box of the decimals' span), in reading order:
		// a new line starts left of where the previous rect ended.
		const rects: DOMRect[] = [];
		for (const w = document.createTreeWalker(digits, NodeFilter.SHOW_TEXT); w.nextNode(); ) {
			const range = document.createRange();
			range.selectNodeContents(w.currentNode);
			rects.push(...range.getClientRects());
		}
		const lines = 1 + rects.filter((q, i) => i > 0 && q.left < rects[i - 1].right - 1).length;
		const rowBox = r.getBoundingClientRect();
		const textBottom = Math.max(...rects.map((q) => q.bottom));
		// Vertical centre of the text against the face (the 40/36 px row it sits in), single line only.
		const textTop = Math.min(...rects.map((q) => q.top));
		const off = Math.abs((textTop + textBottom) / 2 - (face.top + face.bottom) / 2);
		return {
			centred: lines > 1 || off <= 3,
			own,
			clippedBy: out,
			inside: text.right <= wrapper.right + 0.5 && text.left >= wrapper.left - 0.5,
			lines,
			// The wrapped lines must not run over the row's border and the text below it.
			above: textBottom <= rowBox.bottom + 0.5,
			shown: (spans[0].textContent! + digits.textContent!).replace(/\s/g, '')
		};
	});
	expect(fits).toEqual({ centred: true, own: true, clippedBy: [], inside: true, lines: wraps ? expect.any(Number) : 1, above: true, shown: expected });
	const [scroll, client] = await page.evaluate(() => [document.documentElement.scrollWidth, document.documentElement.clientWidth]);
	expect(scroll, `page scroll width at client width ${client}`).toBeLessThanOrEqual(client);
}
/** The visible text of a typed amount: symbol, grouped integer part, decimals (en-US groups with commas). */
const shownAs = (symbol: string, raw: string) => {
	const [int, dec = '00'] = raw.split('.');
	return `${symbol}${int.replace(/\B(?=(\d{3})+$)/g, ',')}.${dec}`;
};
async function incomeForm(page: Page) {
	const dialog = await expenseForm(page);
	await dialog.getByLabel('Kind').selectOption('income');
	return page.getByRole('dialog', { name: 'New income' });
}
const rowOf = (form: Locator, label: string) => form.getByLabel(label, { exact: true });
const fontSize = (field: Locator) => field.locator('xpath=ancestor::*[@data-testid="amount-row"][1]//*[@aria-hidden="true"]').first().evaluate((e) => getComputedStyle(e).fontSize);
const height = (field: Locator) => field.locator('xpath=ancestor::*[@data-testid="amount-row"][1]').evaluate((e) => e.getBoundingClientRect().height);
const shot = (page: Page, info: TestInfo, form: Locator, name: string) => (SHOTS ? form.screenshot({ path: `${SHOTS}/${name}-${info.project.name}.png` }) : Promise.resolve());

/** Forces DejaVu Sans (digits about 0.70 em wide in bold, wider than the usual Noto/Segoe); fails if the font is not the one measured. */
async function useWideFont(page: Page) {
	await page.addStyleTag({ content: '* { font-family: "DejaVu Sans" !important; }' });
	const digit = await page.evaluate(() => {
		const s = document.createElement('span');
		s.style.cssText = 'font: 700 100px "DejaVu Sans"; position: absolute; visibility: hidden';
		s.textContent = '0';
		document.body.append(s);
		const w = s.getBoundingClientRect().width;
		s.remove();
		return w / 100;
	});
	expect(digit, 'DejaVu Sans bold digit width in em (a fallback font would be far from 0.696)').toBeGreaterThan(0.68);
}

for (const font of ['default font', 'DejaVu Sans'] as const) {
	for (const [name, open, labels, symbols] of [
		['transfer one amount', (p: Page) => transferForm(p, 'E2E A · CRC', 'E2E B · CRC'), ['Amount'], ['₡']],
		['transfer two amounts', (p: Page) => transferForm(p, 'E2E A · CRC', 'E2E USD · USD'), ['Amount', 'Amount received'], ['₡', '$']],
		['expense', expenseForm, ['Amount'], ['₡']],
		['income', incomeForm, ['Amount'], ['₡']]
	] as const) {
		test(`amount_fits_${name.replaceAll(' ', '_')}_${font.replaceAll(' ', '_')}`, async ({ page }, info) => {
			await setup(page, info, name.replaceAll(' ', ''));
			const form = await open(page);
			if (font !== 'default font') await useWideFont(page);
			const first = rowOf(form, labels[0]);
			await first.fill('1234');
			const shortSize = await fontSize(first);
			const shortHeight = await height(first);
			expect(shortSize).toBe(name === 'transfer two amounts' ? '30px' : '36px');
			if (font === 'default font') await shot(page, info, form, `${name.replaceAll(' ', '-')}-short`);
			// Last filled = the active field, whose border (and so the row height) is the one measured before.
			for (const [i, label] of labels.map((l, i) => [i, l] as const).reverse()) {
				await rowOf(form, label).fill(BIG);
				await expectFits(page, rowOf(form, label), shownAs(symbols[i], BIG));
			}
			expect(await height(first)).toBe(shortHeight);
			if (font === 'default font') await shot(page, info, form, `${name.replaceAll(' ', '-')}-999`);
			await first.fill('1234');
			expect(await fontSize(first)).toBe(shortSize);
		});
	}
}

// The field accepts 20 characters, more than the 1 rem floor can hold on one line in the narrow column: it then wraps
// onto a second line inside the row (the row grows), every digit stays visible and nothing runs over the text below.
test('amount_longest_input_wraps_without_cutting', async ({ page }, info) => {
	await setup(page, info, 'longest');
	const form = await transferForm(page, 'E2E A · CRC', 'E2E B · CRC');
	await useWideFont(page);
	const field = rowOf(form, 'Amount');
	await field.fill('9'.repeat(20));
	await expectFits(page, field, shownAs('₡', '9'.repeat(20)), true);
	await shot(page, info, form, 'transfer-one-amount-20-digits');
});

test('amount_fits_edit_transfer_and_widths', async ({ page }, info) => {
	const { a, b, usd } = await setup(page, info, 'edit');
	const send = (to: string, amountTo?: string) => post(page, info, '/api/transfers', { from_account: a.id, to_account: to, amount: BIG, amount_to: amountTo, occurred_at: crAt('00:10'), description: 'E2E move', idempotency_key: crypto.randomUUID() });
	await send(b.id);
	await send(usd.id, BIG);
	for (const [leg, labels, symbols] of [[/E2E A ⇄ E2E B/, ['Amount'], ['₡']], [/E2E A ⇄ E2E USD/, ['Amount', 'Amount received'], ['₡', '$']]] as const) {
		for (const width of [320, 390, 1023, 1024, 1100, 1440]) {
			await page.setViewportSize({ width, height: 900 });
			await page.goto('/expenses');
			await page.getByRole('button', { name: leg }).first().click();
			const form = page.getByRole('dialog', { name: 'Edit transfer' });
			for (const [i, label] of labels.entries()) await expectFits(page, rowOf(form, label), shownAs(symbols[i], BIG));
		}
	}
});
