import { expect, test, type Page, type TestInfo } from '@playwright/test';
import { crToday, makeUser, uniq, crAt } from './helpers';

const origin = (info: TestInfo) => new URL(info.project.use.baseURL!).origin;
const isMobile = (info: TestInfo) => info.project.name === 'mobile';
const olderDate = () => {
	const date = new Date(`${crToday()}T12:00:00Z`);
	date.setUTCMonth(date.getUTCMonth() - 1);
	return date.toISOString().slice(0, 10);
};

async function openReviewNav(page: Page, info: TestInfo) {
	if (isMobile(info)) await page.getByRole('button', { name: 'Open menu' }).click();
	return page.getByRole('navigation', { name: 'Primary' }).getByRole('link', { name: /Review/ });
}

async function call(page: Page, info: TestInfo, method: 'post' | 'patch' | 'put', path: string, data: object) {
	const response = await page.request[method](path, { data, headers: { origin: origin(info) } });
	expect(response.ok(), await response.text()).toBe(true);
	return response.json();
}

async function setup(page: Page, info: TestInfo, suffix: string) {
	await makeUser(page, uniq(`e2e-review-${suffix}-${info.project.name}@example.test`));
	const account = (await call(page, info, 'post', '/api/accounts', { name: 'E2E Review', currency: 'CRC', type: 'bank', initial_balance: '0' })) as { id: string };
	const category = async (name: string) => (await call(page, info, 'post', '/api/categories', { name, kind: 'expense' })) as { id: string };
	const entry = async (accountId: string, categoryId: string, description: string, date = crToday()) => {
		const created = (await call(page, info, 'post', '/api/entries', { kind: 'expense', amount: '10', account_id: accountId, category_id: categoryId, occurred_at: crAt('10:00', date), description, idempotency_key: crypto.randomUUID() })) as { id: string };
		await call(page, info, 'patch', `/api/entries/${created.id}`, { review_state: 'guessed' });
		return created;
	};
	return { account, category, entry };
}

test('accept_clears', async ({ page }, info) => {
	const { account, category, entry } = await setup(page, info, 'accept');
	const food = await category('E2E Food');
	const created = await entry(account.id, food.id, 'E2E review one');
	await entry(account.id, food.id, 'E2E review older', olderDate());
	await page.goto('/review');
	const row = page.getByRole('listitem').filter({ hasText: 'E2E review one' });
	await expect(row).toBeVisible();
	await expect(page.getByText('This period: 1 · Total: 2')).toBeVisible();
	await expect(page.getByRole('heading', { name: 'To review · 1' })).toBeVisible();
	const reviewNav = await openReviewNav(page, info);
	await expect(reviewNav).toContainText('2');
	if (isMobile(info)) await page.keyboard.press('Escape');
	const accepted = page.waitForResponse((response) => response.request().method() === 'PATCH' && response.url().includes('/api/entries/'));
	if (isMobile(info)) {
		await row.getByRole('button', { name: 'Accept', exact: true }).click();
	} else {
		await row.locator('> button').click();
		await page.getByRole('complementary').last().getByRole('button', { name: 'Accept', exact: true }).click();
	}
	await accepted;
	await expect(row).toHaveCount(0);
	await expect(page.getByText('This period: 0 · Total: 1')).toBeVisible();
	await expect(page.getByRole('heading', { name: 'To review · 0' })).toBeVisible();
	if (isMobile(info)) await page.getByRole('button', { name: 'Open menu' }).click();
	await expect(reviewNav).toHaveText(/Review\s*1/);
	const saved = await page.request.get(`/api/entries?month=${crToday().slice(0, 7)}`, { headers: { origin: origin(info) } });
	expect((await saved.json() as { id: string; review_state: string }[]).find((item) => item.id === created.id)).toMatchObject({ review_state: 'none' });
});

test('change_category_then_accept', async ({ page }, info) => {
	const { account, category, entry } = await setup(page, info, 'category');
	const food = await category('E2E Food');
	const transport = await category('E2E Transport');
	const created = await entry(account.id, food.id, 'E2E review category');
	await page.goto('/review');
	const row = page.getByRole('listitem').filter({ hasText: 'E2E review category' });
	const controls = isMobile(info) ? row : page.getByRole('complementary').last();
	if (isMobile(info)) {
		await expect(row.getByRole('button', { name: 'Accept', exact: true })).toBeVisible();
		await expect(row.getByRole('button', { name: 'Change', exact: true })).toBeVisible();
		await row.getByRole('button', { name: 'Change' }).click();
	} else await row.locator('> button').click();
	await controls.getByRole('radio', { name: 'E2E Transport' }).click();
	const patched = page.waitForResponse((response) => response.request().method() === 'PATCH' && response.url().includes(`/api/entries/${created.id}`));
	await controls.getByRole('button', { name: 'Accept', exact: true }).click();
	await patched;
	const saved = await page.request.get(`/api/entries?month=${crToday().slice(0, 7)}`, { headers: { origin: origin(info) } });
	expect(saved.ok()).toBe(true);
	expect((await saved.json() as { id: string; category: { id: string }; review_state: string }[]).find((item) => item.id === created.id)).toMatchObject({ category: { id: transport.id }, review_state: 'none' });
});

test('view_only_cannot_accept', async ({ page }, info) => {
	const owner = await makeUser(page, uniq(`e2e-review-owner-${info.project.name}@example.test`));
	const viewer = await makeUser(page, uniq(`e2e-review-viewer-${info.project.name}@example.test`));
	await page.request.post('/api/auth/login', { data: owner, headers: { origin: origin(info) } });
	const account = (await call(page, info, 'post', '/api/accounts', { name: 'E2E View review', currency: 'CRC', type: 'bank', initial_balance: '0' })) as { id: string };
	const category = (await call(page, info, 'post', '/api/categories', { name: 'E2E Food', kind: 'expense' })) as { id: string };
	const created = (await call(page, info, 'post', '/api/entries', { kind: 'expense', amount: '10', account_id: account.id, category_id: category.id, occurred_at: crAt('10:00'), description: 'E2E view-only review', idempotency_key: crypto.randomUUID() })) as { id: string };
	await call(page, info, 'patch', `/api/entries/${created.id}`, { review_state: 'guessed' });
	await call(page, info, 'put', `/api/accounts/${account.id}/shares`, { email: viewer.email, permission: 'view' });
	await page.request.post('/api/auth/login', { data: viewer, headers: { origin: origin(info) } });
	await page.goto('/review');
	await expect(page.getByRole('listitem').filter({ hasText: 'E2E view-only review' })).toBeVisible();
	await expect(page.getByRole('button', { name: 'Accept' })).toHaveCount(0);
	if (!isMobile(info)) {
		const panel = page.getByRole('complementary').last();
		await expect(panel.getByText('Detail · E2E view-only review')).toBeVisible();
		await expect(panel.getByText('Read-only: account shared with you without edit permission')).toBeVisible();
	}
});
