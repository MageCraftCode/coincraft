import { expect, test, type Page, type TestInfo } from '@playwright/test';
import { makeUser, uniq } from './helpers';

const formatMoney = (amount: string, currency: string) =>
	new Intl.NumberFormat('en-US', { style: 'currency', currencyDisplay: 'narrowSymbol', currency, minimumFractionDigits: 2, maximumFractionDigits: 2 }).format(
		amount as unknown as number
	);

async function expectNoHorizontalScroll(page: Page) {
	const [scrollWidth, innerWidth] = await page.evaluate(() => [document.documentElement.scrollWidth, window.innerWidth]);
	expect(scrollWidth).toBeLessThanOrEqual(innerWidth);
}

type Acc = { id: string; balance: string };
async function setup(page: Page, info: TestInfo, tag: string) {
	await makeUser(page, uniq(`e2e-acct-${tag}-${info.project.name}@example.test`));
	const headers = { origin: new URL(info.project.use.baseURL!).origin };
	const create = async (data: object) => {
		const res = await page.request.post('/api/accounts', { data: { currency: 'CRC', ...data }, headers });
		expect(res.ok(), await res.text()).toBe(true);
		return (await res.json()) as Acc;
	};
	const adjustments = async (id: string) => {
		const res = await page.request.get(`/api/entries?month=${new Date().toISOString().slice(0, 7)}&account=${id}`);
		return ((await res.json()) as { kind: string }[]).filter((e) => e.kind === 'adjustment');
	};
	const balance = async (id: string) => ((await (await page.request.get('/api/accounts')).json()) as Acc[]).find((a) => a.id === id)!.balance;
	return { create, adjustments, balance };
}
const save = (page: Page, method: string) =>
	Promise.all([page.waitForResponse((r) => r.request().method() === method), page.getByRole('button', { name: 'Save' }).click()]);

test('editing saldo actual books one adjustment; an unchanged save books none', async ({ page }, info) => {
	const { create, adjustments, balance } = await setup(page, info, 'adjust');
	const acc = await create({ name: 'E2E Ajuste', type: 'bank', initial_balance: '1000' });
	await page.goto(`/accounts/${acc.id}`);
	await expectNoHorizontalScroll(page);
	await page.getByRole('button', { name: 'Save' }).click();
	await expect(page.getByRole('button', { name: 'Save' })).toBeEnabled();
	expect(await adjustments(acc.id)).toHaveLength(0);

	await page.getByLabel('Current balance').fill('1250.50');
	await expect(page.getByRole('status')).toContainText(`+${formatMoney('250.50', 'CRC')}`);
	await page.getByLabel('Note (optional)').fill('Statement match');
	await save(page, 'POST');
	await expect.poll(() => adjustments(acc.id).then((a) => a.length)).toBe(1);
	expect(Number(await balance(acc.id))).toBe(1250.5);
	await expect(page.getByLabel('Note (optional)')).toHaveCount(0);
	await page.getByRole('button', { name: 'Save' }).click();
	await expect(page.getByRole('button', { name: 'Save' })).toBeEnabled();
	expect(await adjustments(acc.id)).toHaveLength(1);
});

test('card last4 and bank persist; a second account cannot take the same key', async ({ page }, info) => {
	const { create } = await setup(page, info, 'last4');
	const first = await create({ name: 'E2E Tarjeta Uno', type: 'card' });
	const second = await create({ name: 'E2E Tarjeta Dos', type: 'card' });
	const digits = page.getByLabel('Last 4 digits of the card (optional)');
	await page.goto(`/accounts/${first.id}`);
	await expect(page.getByLabel('Bank (optional)')).toBeDisabled();
	await digits.fill('4821');
	await page.getByLabel('Bank (optional)').selectOption('BAC');
	await save(page, 'PATCH');
	await page.reload();
	await expect(digits).toHaveValue('4821');
	await expect(page.getByLabel('Bank (optional)')).toHaveValue('BAC');

	await page.goto(`/accounts/${second.id}`);
	await digits.fill('12a');
	await page.getByRole('button', { name: 'Save' }).click();
	await expect(page.getByRole('alert')).toHaveText('Enter exactly 4 digits.');
	await digits.fill('4821');
	await page.getByLabel('Bank (optional)').selectOption('BAC');
	await save(page, 'PATCH');
	await expect(page.getByRole('alert')).toHaveText('Another account already uses these digits.');
	await expectNoHorizontalScroll(page);
});

test('cash account has no mail import group', async ({ page }, info) => {
	const { create } = await setup(page, info, 'cash');
	const cash = await create({ name: 'E2E Efectivo', type: 'cash' });
	await page.goto(`/accounts/${cash.id}`);
	await expect(page.getByLabel('Name')).toBeVisible();
	await expect(page.getByRole('heading', { name: 'Email import' })).toHaveCount(0);
	await expect(page.getByLabel('Bank (optional)')).toHaveCount(0);
});
