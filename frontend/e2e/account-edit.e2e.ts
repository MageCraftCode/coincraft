import { expect, test, type Page, type TestInfo } from '@playwright/test';
import { makeUser, uniq } from './helpers';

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
	await expect(page.getByRole('status')).toHaveText(/\+\S?250\.50/);
	await page.getByLabel('Note (optional)').fill('Statement match');
	await save(page, 'POST');
	await expect.poll(() => adjustments(acc.id).then((a) => a.length)).toBe(1);
	expect(Number(await balance(acc.id))).toBe(1250.5);
	await expect(page.getByLabel('Note (optional)')).toHaveCount(0);
	await page.getByRole('button', { name: 'Save' }).click();
	await expect(page.getByRole('button', { name: 'Save' })).toBeEnabled();
	expect(await adjustments(acc.id)).toHaveLength(1);
});

test('editing saldo inicial alone books no adjustment; both typed ends at the typed saldo actual', async ({ page }, info) => {
	const { create, adjustments, balance } = await setup(page, info, 'initial');
	const acc = await create({ name: 'E2E Inicial', type: 'bank', initial_balance: '500' });
	await page.goto(`/accounts/${acc.id}`);
	await page.getByLabel('Initial balance').fill('800');
	await expect(page.getByRole('status')).toHaveCount(0);
	await save(page, 'PATCH');
	await expect(page.getByRole('button', { name: 'Save' })).toBeEnabled();
	expect(await adjustments(acc.id)).toHaveLength(0);
	expect(Number(await balance(acc.id))).toBe(800);

	await page.getByLabel('Initial balance').fill('900');
	await page.getByLabel('Current balance').fill('1234.50');
	await expect(page.getByRole('status')).toHaveCount(0);
	await save(page, 'POST');
	await expect.poll(() => adjustments(acc.id).then((a) => a.length)).toBe(1);
	expect(Number(await balance(acc.id))).toBe(1234.5);
});

test('a failed adjust retries with the same idempotency key and books once', async ({ page }, info) => {
	const { create, adjustments, balance } = await setup(page, info, 'retry');
	const acc = await create({ name: 'E2E Reintento', type: 'bank', initial_balance: '100' });
	await page.goto(`/accounts/${acc.id}`);
	const keys: string[] = [];
	let failed = false;
	await page.route('**/api/accounts/*/adjust', (route) => {
		keys.push(route.request().postDataJSON().idempotency_key);
		if (failed) return route.continue();
		failed = true;
		return route.fulfill({ status: 500, contentType: 'application/json', body: JSON.stringify({ code: 'internal', message: 'boom' }) });
	});
	await page.getByLabel('Current balance').fill('150');
	await page.getByRole('button', { name: 'Save' }).click();
	await expect(page.getByRole('alert')).toBeVisible();
	await save(page, 'POST');
	await expect.poll(() => adjustments(acc.id).then((a) => a.length)).toBe(1);
	expect(keys).toHaveLength(2);
	expect(keys[1]).toBe(keys[0]);
	expect(Number(await balance(acc.id))).toBe(150);
});

test('a lost adjust response then a changed target uses a fresh key and ends at the new target', async ({ page }, info) => {
	const { create, adjustments, balance } = await setup(page, info, 'lost');
	const acc = await create({ name: 'E2E Perdida', type: 'bank', initial_balance: '50' });
	await page.goto(`/accounts/${acc.id}`);
	const keys: string[] = [];
	let lost = false;
	await page.route('**/api/accounts/*/adjust', async (route) => {
		keys.push(route.request().postDataJSON().idempotency_key);
		if (lost) return route.continue();
		lost = true;
		await route.fetch(); // the server books it; only the response is lost
		return route.fulfill({ status: 500, contentType: 'application/json', body: JSON.stringify({ code: 'internal', message: 'boom' }) });
	});
	await page.getByLabel('Current balance').fill('100.00');
	await page.getByRole('button', { name: 'Save' }).click();
	await expect(page.getByRole('alert')).toBeVisible();
	await page.getByLabel('Current balance').fill('250.75');
	await save(page, 'POST');
	await expect(page.getByRole('alert')).toHaveCount(0);
	await expect(page.getByRole('button', { name: 'Save' })).toBeEnabled();
	expect(keys).toHaveLength(2);
	expect(keys[1]).not.toBe(keys[0]);
	expect(Number(await balance(acc.id))).toBe(250.75);
	expect((await adjustments(acc.id)).length).toBe(2);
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

	// last: the clash above needs the first account to still hold the bank
	await page.goto(`/accounts/${first.id}`);
	await expect(page.getByLabel('Bank (optional)')).toHaveValue('BAC');
	await page.getByLabel('Bank (optional)').selectOption({ label: 'No bank' });
	await save(page, 'PATCH');
	const stored = (await (await page.request.get('/api/accounts')).json()) as { id: string; bank: string | null }[];
	expect(stored.find((a) => a.id === first.id)!.bank).toBeNull();
});

test('a bank outside the built-in list survives a save from the page', async ({ page }, info) => {
	const { create } = await setup(page, info, 'custombank');
	const headers = { origin: new URL(info.project.use.baseURL!).origin };
	const post = async (url: string, data: object, method: 'post' | 'put' = 'post') => {
		const res = await page.request[method](url, { data, headers });
		expect(res.ok(), await res.text()).toBe(true);
	};
	// a custom bank exists only as a pattern domain, and saving a pattern needs a (fake) mailbox
	const domain = 'bncr.fi.cr'; // the fake mailbox's unsupported bank; global-setup removes its patterns
	await post('/api/bank-import/source', { address: 'titular.prueba@example.com', password: 'e2e fake app password' }, 'put');
	const field = (label: string) => ({ label });
	await post('/api/bank-import/patterns', { pattern: { domain, subject_regex: '(?i)^compra aprobada', money_format: 'us', kind: 'expense', ignore_reason: null, fields: { amount: field('Monto'), currency: { fixed: 'CRC' }, date: { regex: 'Fecha: (\\S+)' }, time: null, merchant: field('Comercio'), hint: null } } });
	const acc = await create({ name: 'E2E Banco Propio', type: 'card', last4: '7305', bank: domain });
	await page.goto(`/accounts/${acc.id}`);
	await expect(page.getByLabel('Bank (optional)')).toHaveValue(domain);
	await page.getByLabel('Name').fill('E2E Banco Renombrado');
	await save(page, 'PATCH');
	await page.reload();
	await expect(page.getByLabel('Name')).toHaveValue('E2E Banco Renombrado');
	await expect(page.getByLabel('Bank (optional)')).toHaveValue(domain);
});

test('cash account has no mail import group', async ({ page }, info) => {
	const { create } = await setup(page, info, 'cash');
	const cash = await create({ name: 'E2E Efectivo', type: 'cash' });
	await page.goto(`/accounts/${cash.id}`);
	await expect(page.getByLabel('Name')).toBeVisible();
	await expect(page.getByRole('heading', { name: 'Email import' })).toHaveCount(0);
	await expect(page.getByLabel('Bank (optional)')).toHaveCount(0);
});
