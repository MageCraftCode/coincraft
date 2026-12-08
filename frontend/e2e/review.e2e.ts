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
	// The badge is what the tab holds (1); the older entry is in another period and the page says so.
	await expect(page.getByRole('heading', { name: 'To review · 1' })).toBeVisible();
	await expect(page.getByRole('tab', { name: 'To review · 1' })).toBeVisible();
	await expect(page.getByTestId('review-elsewhere')).toContainText('1 more to review in another period');
	const reviewNav = await openReviewNav(page, info);
	await expect(reviewNav).toHaveText(/Review\s*1/);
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
	await expect(page.getByRole('heading', { name: 'To review · 0' })).toBeVisible();
	if (isMobile(info)) await page.getByRole('button', { name: 'Open menu' }).click();
	await expect(reviewNav).toHaveText(/^\s*Review\s*$/);
	await expect(page.getByTestId('review-elsewhere')).toContainText('1 more to review in another period');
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

test('other_period_only_leaves_the_badge_empty_and_show_goes_there', async ({ page }, info) => {
	const { account, category, entry } = await setup(page, info, 'other-period');
	const food = await category('E2E Food');
	await entry(account.id, food.id, 'E2E elsewhere', olderDate());
	await page.goto('/review');
	await expect(page.getByRole('tab', { name: 'To review · 0' })).toBeVisible();
	const line = page.getByTestId('review-elsewhere');
	await expect(line).toContainText('1 more to review in another period');
	await expect(page.getByTestId('review-hidden')).toHaveCount(0);
	const nav = await openReviewNav(page, info);
	await expect(nav).toHaveText(/^\s*Review\s*$/);
	if (isMobile(info)) await page.keyboard.press('Escape');
	const show = line.getByRole('button', { name: /^Show/ });
	expect((await show.boundingBox())!.height).toBeGreaterThanOrEqual(44);
	await show.click();
	await expect(page.getByRole('listitem').filter({ hasText: 'E2E elsewhere' })).toBeVisible();
	await expect(page.getByRole('tab', { name: 'To review · 1' })).toBeVisible();
	await expect(line).toHaveCount(0);
	await expect(await openReviewNav(page, info)).toHaveText(/Review\s*1/);
});

test('hidden_account_is_a_line_not_a_badge_and_show_opens_the_panel_without_changing_it', async ({ page }, info) => {
	const { account, category, entry } = await setup(page, info, 'hidden');
	const food = await category('E2E Food');
	await entry(account.id, food.id, 'E2E in hidden');
	await call(page, info, 'patch', '/api/me', { hidden_accounts: [account.id] });
	await page.goto('/review');
	await expect(page.getByRole('tab', { name: 'To review · 0' })).toBeVisible();
	const line = page.getByTestId('review-hidden');
	await expect(line).toContainText('1 more in a hidden account');
	await expect(page.getByTestId('review-elsewhere')).toHaveCount(0);
	await expect(await openReviewNav(page, info)).toHaveText(/^\s*Review\s*$/);
	if (isMobile(info)) await page.keyboard.press('Escape');
	await page.getByRole('tab', { name: /^Not understood/ }).click();
	await line.getByRole('button', { name: /^Show/ }).click();
	await expect(page.getByRole('tab', { name: /^To review/ })).toHaveAttribute('aria-selected', 'true');
	const panel = page.getByRole('dialog', { name: 'Period and accounts' });
	await expect(panel).toBeVisible();
	const stored = async () => ((await (await page.request.get('/api/me')).json()) as { hidden_accounts: string[] }).hidden_accounts;
	expect(await stored()).toEqual([account.id]); // opening the panel changes nothing
	await panel.getByRole('switch', { name: 'Include E2E Review' }).click();
	await expect(page.getByRole('listitem').filter({ hasText: 'E2E in hidden' })).toBeVisible();
	await expect(line).toHaveCount(0);
	await expect(page.getByRole('tab', { name: 'To review · 1' })).toBeVisible();
	await expect.poll(stored).toEqual([]);
});

test('view_only_entries_do_not_count', async ({ page }, info) => {
	const owner = await makeUser(page, uniq(`e2e-review-vo-owner-${info.project.name}@example.test`));
	const viewer = await makeUser(page, uniq(`e2e-review-vo-viewer-${info.project.name}@example.test`));
	await page.request.post('/api/auth/login', { data: owner, headers: { origin: origin(info) } });
	const account = (await call(page, info, 'post', '/api/accounts', { name: 'E2E View count', currency: 'CRC', type: 'bank', initial_balance: '0' })) as { id: string };
	const category = (await call(page, info, 'post', '/api/categories', { name: 'E2E Food', kind: 'expense' })) as { id: string };
	const created = (await call(page, info, 'post', '/api/entries', { kind: 'expense', amount: '10', account_id: account.id, category_id: category.id, occurred_at: crAt('10:00'), description: 'E2E view count', idempotency_key: crypto.randomUUID() })) as { id: string };
	await call(page, info, 'patch', `/api/entries/${created.id}`, { review_state: 'guessed' });
	await call(page, info, 'put', `/api/accounts/${account.id}/shares`, { email: viewer.email, permission: 'view' });
	await page.request.post('/api/auth/login', { data: viewer, headers: { origin: origin(info) } });
	await page.goto('/review');
	await expect(page.getByRole('listitem').filter({ hasText: 'E2E view count' })).toBeVisible();
	await expect(page.getByRole('tab', { name: 'To review · 0' })).toBeVisible();
	await expect(page.getByRole('heading', { name: 'To review · 0' })).toBeVisible();
	// the listed row sits under its own heading, not under the "0"
	await expect(page.getByRole('heading', { name: 'Read-only: account shared with you without edit permission', level: 3 })).toBeVisible();
	await expect(await openReviewNav(page, info)).toHaveText(/^\s*Review\s*$/);
});

test('badge_tab_and_header_agree', async ({ page }, info) => {
	const { account, category, entry } = await setup(page, info, 'agree');
	const food = await category('E2E Food');
	await entry(account.id, food.id, 'E2E agree one');
	await entry(account.id, food.id, 'E2E agree two');
	await page.goto('/review');
	await expect(page.getByRole('heading', { name: 'To review · 2' })).toBeVisible();
	await expect(page.getByRole('tab', { name: 'To review · 2' })).toBeVisible();
	await expect(page.getByTestId('review-elsewhere')).toHaveCount(0);
	await expect(page.getByTestId('review-hidden')).toHaveCount(0);
	await expect(await openReviewNav(page, info)).toHaveText(/Review\s*2/);
	// every page shows the same badge, not only Review
	await page.goto('/expenses');
	await expect(await openReviewNav(page, info)).toHaveText(/Review\s*2/);
});

test('lines_show_on_every_tab_and_show_returns_to_to_review', async ({ page }, info) => {
	const { account, category, entry } = await setup(page, info, 'tabs');
	const food = await category('E2E Food');
	await entry(account.id, food.id, 'E2E far away', olderDate());
	await page.goto('/review');
	await page.getByRole('tab', { name: /^Not understood/ }).click();
	const line = page.getByTestId('review-elsewhere');
	await expect(line).toContainText('1 more to review in another period');
	// order: tabs, the lines, then the tab's content
	const tabs = await page.getByRole('tablist').boundingBox();
	const lineBox = await line.boundingBox();
	const panel = await page.getByRole('tabpanel').boundingBox();
	expect(tabs!.y).toBeLessThan(lineBox!.y);
	expect(lineBox!.y).toBeLessThan(panel!.y);
	await line.getByRole('button', { name: /^Show/ }).click();
	await expect(page.getByRole('tab', { name: /^To review · 1/ })).toHaveAttribute('aria-selected', 'true');
	await expect(page.getByRole('listitem').filter({ hasText: 'E2E far away' })).toBeVisible();
});

test('detail_opens_on_an_entry_you_can_act_on_before_a_view_only_one', async ({ page }, info) => {
	const owner = await makeUser(page, uniq(`e2e-review-sel-owner-${info.project.name}@example.test`));
	const viewer = await makeUser(page, uniq(`e2e-review-sel-viewer-${info.project.name}@example.test`));
	await page.request.post('/api/auth/login', { data: owner, headers: { origin: origin(info) } });
	const shared = (await call(page, info, 'post', '/api/accounts', { name: 'E2E Shared view', currency: 'CRC', type: 'bank', initial_balance: '0' })) as { id: string };
	const category = (await call(page, info, 'post', '/api/categories', { name: 'E2E Food', kind: 'expense' })) as { id: string };
	const early = (await call(page, info, 'post', '/api/entries', { kind: 'expense', amount: '10', account_id: shared.id, category_id: category.id, occurred_at: crAt('08:00'), description: 'E2E early view-only', idempotency_key: crypto.randomUUID() })) as { id: string };
	await call(page, info, 'patch', `/api/entries/${early.id}`, { review_state: 'guessed' });
	await call(page, info, 'put', `/api/accounts/${shared.id}/shares`, { email: viewer.email, permission: 'view' });
	await page.request.post('/api/auth/login', { data: viewer, headers: { origin: origin(info) } });
	const own = (await call(page, info, 'post', '/api/accounts', { name: 'E2E Own', currency: 'CRC', type: 'bank', initial_balance: '0' })) as { id: string };
	const mine = (await call(page, info, 'post', '/api/categories', { name: 'E2E Mine', kind: 'expense' })) as { id: string };
	const late = (await call(page, info, 'post', '/api/entries', { kind: 'expense', amount: '10', account_id: own.id, category_id: mine.id, occurred_at: crAt('09:00'), description: 'E2E late own', idempotency_key: crypto.randomUUID() })) as { id: string };
	await call(page, info, 'patch', `/api/entries/${late.id}`, { review_state: 'guessed' });
	await page.goto('/review');
	const items = page.getByRole('listitem').filter({ hasText: /E2E (late own|early view-only)/ });
	await expect(items.first()).toContainText('E2E late own');
	if (!isMobile(info)) await expect(page.getByRole('complementary').last().getByText('Detail · E2E late own')).toBeVisible();
});

test('show_planned_toggle_changes_what_the_badge_counts', async ({ page }, info) => {
	const { account, category, entry } = await setup(page, info, 'planned');
	const food = await category('E2E Food');
	await entry(account.id, food.id, 'E2E planned later', '2099-01-10');
	await page.goto('/review');
	const toggle = page.getByRole('button', { name: 'Show planned' });
	await expect(toggle).toHaveAttribute('aria-pressed', 'true');
	const line = page.getByTestId('review-elsewhere');
	await expect(line).toContainText('1 more to review in another period');
	await line.getByRole('button', { name: /^Show/ }).click();
	await expect(page.getByRole('listitem').filter({ hasText: 'E2E planned later' })).toBeVisible();
	await expect(page.getByRole('tab', { name: 'To review · 1' })).toBeVisible();
	await expect(await openReviewNav(page, info)).toHaveText(/Review\s*1/);
	if (isMobile(info)) await page.keyboard.press('Escape');
	// off: the planned entry leaves the list, the tab and the badge, and no line points to it
	await toggle.click();
	await expect(toggle).toHaveAttribute('aria-pressed', 'false');
	await expect(page.getByRole('listitem').filter({ hasText: 'E2E planned later' })).toHaveCount(0);
	await expect(page.getByRole('tab', { name: 'To review · 0' })).toBeVisible();
	await expect(page.getByTestId('review-elsewhere')).toHaveCount(0);
	await expect(await openReviewNav(page, info)).toHaveText(/^\s*Review\s*$/);
	if (isMobile(info)) await page.keyboard.press('Escape');
	// on again: back
	await toggle.click();
	await expect(page.getByRole('tab', { name: 'To review · 1' })).toBeVisible();
	await expect(await openReviewNav(page, info)).toHaveText(/Review\s*1/);
});

test('unhiding_after_a_slow_me_refreshes_badge_tab_and_list', async ({ page }, info) => {
	const { account, category, entry } = await setup(page, info, 'slow-me');
	const other = (await call(page, info, 'post', '/api/accounts', { name: 'E2E Review B', currency: 'CRC', type: 'bank', initial_balance: '0' })) as { id: string };
	const food = await category('E2E Food');
	await entry(account.id, food.id, 'E2E in A');
	await entry(other.id, food.id, 'E2E in B');
	await call(page, info, 'patch', '/api/me', { hidden_accounts: [other.id] });
	await page.goto('/review'); // stores the period, so the next load starts before /me answers
	await expect(page.getByTestId('review-hidden')).toBeVisible();
	// the list and the summary load while GET /me is held back
	await page.route('**/api/me', async (route) => {
		if (route.request().method() === 'GET') await new Promise((r) => setTimeout(r, 1500));
		await route.continue();
	});
	const answered = page.waitForResponse((r) => r.request().method() === 'GET' && new URL(r.url()).pathname === '/api/me');
	await page.reload();
	await expect(page.getByTestId('review-hidden')).toBeVisible();
	await answered;
	await page.getByTestId('review-hidden').getByRole('button', { name: /^Show/ }).click();
	await page.getByRole('dialog', { name: 'Period and accounts' }).getByRole('switch', { name: 'Include E2E Review B' }).click();
	await expect(page.getByRole('listitem').filter({ hasText: 'E2E in B' })).toBeVisible();
	await expect(page.getByRole('tab', { name: 'To review · 2' })).toBeVisible();
	await expect(page.getByTestId('review-hidden')).toHaveCount(0);
	await page.keyboard.press('Escape');
	await expect(await openReviewNav(page, info)).toHaveText(/Review\s*2/);
});
