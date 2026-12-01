import { expect, test, type Page } from '@playwright/test';
import { PW, crToday, makeUser, uniq, crAt } from './helpers';

const origin = () => new URL(test.info().project.use.baseURL!).origin;
async function post(page: Page, path: string, data: object) {
	const res = await page.request.post(path, { data, headers: { origin: origin() } });
	expect(res.ok(), await res.text()).toBe(true);
	return res.json();
}
/** From 07:00 on its start day a user also gets a "report ready" notice, which breaks the exact unread counts: move the start day off today unless the test needs day 1. */
async function user(page: Page, tag: string, keepStartDay = false) {
	await makeUser(page, uniq(`e2e-bell-${tag}-${test.info().project.name}@example.test`), 'es');
	if (keepStartDay) return;
	const res = await page.request.patch('/api/me', { data: { month_start_day: crToday().endsWith('-15') ? 16 : 15 }, headers: { origin: origin() } });
	expect(res.ok(), await res.text()).toBe(true);
}
/** A tick that loaded the user before the patch still raises the day-1 report in the same run as the limit notice: dismiss it. */
async function dismissReports(page: Page) {
	const notices = (await (await page.request.get('/api/notifications')).json()) as { id: string; kind: string }[];
	for (const n of notices.filter((n) => n.kind === 'report_ready')) await page.request.post(`/api/notifications/${n.id}/dismiss`, { headers: { origin: origin() } });
}
/** An account whose balance is under its limit; the notifier tick (2 s in e2e) then raises the notice. */
async function lowAccount(page: Page, name: string) {
	const account = await post(page, '/api/accounts', { name, currency: 'CRC', type: 'bank', initial_balance: '0', balance_limit: '0' });
	const cat = await post(page, '/api/categories', { name: `Cat ${name}`, kind: 'expense' });
	await post(page, '/api/entries', { kind: 'expense', amount: '100', account_id: account.id, category_id: cat.id, occurred_at: crAt('00:10'), idempotency_key: crypto.randomUUID() });
}
const bell = (page: Page) => page.getByRole('button', { name: /^Avisos/ });
const list = (page: Page) => page.getByRole('dialog', { name: 'Avisos' });
/** The badge comes with the summary, so reload until the tick has produced `label`. */
const waitBell = (page: Page, label: string) =>
	expect(async () => {
		await dismissReports(page);
		await page.goto('/');
		await expect(bell(page)).toHaveAttribute('aria-label', label, { timeout: 1_500 });
	}).toPass({ timeout: 30_000 });
const row = (page: Page, name: string) => list(page).getByRole('listitem').filter({ hasText: `Cuenta bajo su límite: ${name}` });

test('badge_and_list', async ({ page }) => {
	await user(page, 'list');
	await lowAccount(page, 'Tarjeta A');
	await waitBell(page, 'Avisos, 1 sin leer');
	await bell(page).click();
	await expect(row(page, 'Tarjeta A')).toBeVisible();
	expect(await list(page).innerText()).not.toContain('₡');
});

test('open_marks_read', async ({ page }) => {
	await user(page, 'open');
	await lowAccount(page, 'Tarjeta B');
	await waitBell(page, 'Avisos, 1 sin leer');
	await bell(page).click();
	await row(page, 'Tarjeta B').getByRole('button').first().click();
	await expect(page).toHaveURL(/\/settings\?tab=accounts$/);
	await expect(bell(page)).toHaveAttribute('aria-label', 'Avisos');
	await bell(page).click();
	await expect(row(page, 'Tarjeta B')).toBeVisible();
	await expect(row(page, 'Tarjeta B').getByRole('button').first()).toHaveClass(/text-left/);
	await expect(row(page, 'Tarjeta B').locator('.text-muted').first()).toBeVisible();
	await expect(row(page, 'Tarjeta B')).not.toContainText('No leído');
});

test('dismiss_removes', async ({ page }) => {
	await user(page, 'dismiss');
	await lowAccount(page, 'Tarjeta C');
	await waitBell(page, 'Avisos, 1 sin leer');
	await expect(page.getByRole('region', { name: 'Avisos' })).toContainText('Tarjeta C');
	await bell(page).click();
	await list(page).getByRole('button', { name: 'Descartar: Cuenta bajo su límite: Tarjeta C' }).click();
	await expect(row(page, 'Tarjeta C')).toHaveCount(0);
	await expect(list(page).getByText('No tienes avisos')).toBeVisible();
	await page.keyboard.press('Escape');
	await expect(page.getByRole('region', { name: 'Avisos' })).toHaveCount(0);
	await expect(bell(page)).toHaveAttribute('aria-label', 'Avisos');
});

test('resumen_cards_max_two', async ({ page }) => {
	await user(page, 'cards');
	for (const n of ['A1', 'A2', 'A3']) await lowAccount(page, `Cuenta ${n}`);
	await waitBell(page, 'Avisos, 3 sin leer');
	const cards = page.getByRole('region', { name: 'Avisos' });
	await expect(cards.getByRole('listitem')).toHaveCount(2);
	await expect(cards.getByRole('button', { name: 'Ver los 3 avisos sin leer' })).toBeVisible();
});

test('empty_state', async ({ page }) => {
	await user(page, 'empty');
	await page.goto('/');
	await bell(page).click();
	await expect(list(page).getByText('No tienes avisos')).toBeVisible();
});

test('drawer_focus_and_popover_width', async ({ page }, info) => {
	await user(page, 'focus');
	await page.goto('/');
	await bell(page).click();
	await expect(list(page)).toBeFocused();
	if (info.project.name === 'desktop') expect((await list(page).boundingBox())!.width).toBe(420);
	else expect((await list(page).boundingBox())!.width).toBeLessThanOrEqual(380);
	await page.keyboard.press('Escape');
	await expect(list(page)).toHaveCount(0);
	await expect(bell(page)).toBeFocused();
});

test('report_link_sets_month', async ({ page }, info) => {
	await user(page, 'month', true);
	await page.goto('/?month=2026-10');
	// The phone header only carries the range text.
	await expect(page.getByText(info.project.name === 'desktop' ? 'Octubre 2026' : /01 oct – 31 oct/).first()).toBeVisible();
});

test('no_leak_across_users', async ({ page, browser }, info) => {
	await user(page, 'leak-a');
	await lowAccount(page, 'Tarjeta A');
	await waitBell(page, 'Avisos, 1 sin leer');
	await expect(page.getByRole('region', { name: 'Avisos' })).toContainText('Tarjeta A');
	const other = await browser.newContext({ baseURL: info.project.use.baseURL });
	const b = await makeUser(await other.newPage(), uniq(`e2e-bell-leak-b-${info.project.name}@example.test`), 'es');
	await other.close();
	// Capture A's real list answer, then replay it as a late in-flight response after B is signed in.
	const first = page.waitForResponse((r) => r.url().endsWith('/api/notifications') && r.request().method() === 'GET');
	await bell(page).click();
	const aBody = await (await first).text();
	expect(aBody).toContain('Tarjeta A');
	await page.keyboard.press('Escape');
	let release = () => {};
	const gate = new Promise<void>((r) => (release = r));
	let held = false;
	let hold2 = false;
	let release2 = () => {};
	const gate2 = new Promise<void>((r) => (release2 = r));
	await page.route('**/api/notifications', async (route) => {
		if (held && hold2) return route.continue();
		if (held) {
			// B's own list request: held so the panel shows the store as it stands, not B's refresh.
			hold2 = true;
			await gate2;
			return route.continue().catch(() => {});
		}
		held = true;
		await gate;
		await route.fulfill({ status: 200, contentType: 'application/json', body: aBody }).catch(() => {});
	});
	await bell(page).click();
	await expect.poll(() => held).toBe(true);
	await page.keyboard.press('Escape');
	// Same SPA instance: sign out and in without a reload.
	if (info.project.name === 'mobile') await page.getByRole('button', { name: 'Abrir menú' }).click();
	await page.getByRole('button', { name: 'Cerrar sesión' }).click();
	await expect(page).toHaveURL(/\/login$/);
	await page.getByLabel(/Email|Correo/).fill(b.email);
	await page.getByLabel(/Password|Contraseña/).fill(PW);
	await page.getByRole('button', { name: /Sign in|Ingresar/ }).click();
	await expect(page.getByTestId('headline')).toBeVisible();
	await expect(bell(page)).toHaveAttribute('aria-label', 'Avisos');
	await expect(page.getByRole('region', { name: 'Avisos' })).toHaveCount(0);
	await page.getByText('Tarjeta A').count().then((n) => expect(n).toBe(0));
	release();
	await page.waitForTimeout(500);
	await expect(page.getByRole('region', { name: 'Avisos' })).toHaveCount(0);
	await bell(page).click();
	await expect.poll(() => hold2).toBe(true);
	await expect(list(page)).not.toContainText('Tarjeta A');
	await expect(bell(page)).toHaveAttribute('aria-label', 'Avisos');
	release2();
	await expect(list(page).getByText('No tienes avisos')).toBeVisible();
	await expect(list(page)).not.toContainText('Tarjeta A');
});

test('drawer_tab_contained', async ({ page }, info) => {
	test.skip(info.project.name !== 'mobile');
	await user(page, 'trap');
	await lowAccount(page, 'Tarjeta T');
	await waitBell(page, 'Avisos, 1 sin leer');
	await bell(page).click();
	const inside = () => page.evaluate(() => !!document.activeElement?.closest('[role=dialog]'));
	for (let i = 0; i < 8; i++) {
		await page.keyboard.press('Tab');
		expect(await inside()).toBe(true);
	}
	for (let i = 0; i < 8; i++) {
		await page.keyboard.press('Shift+Tab');
		expect(await inside()).toBe(true);
	}
});

test('dismiss_keeps_focus_in_drawer', async ({ page }, info) => {
	test.skip(info.project.name !== 'mobile');
	await user(page, 'dfocus');
	for (const n of ['F1', 'F2', 'F3']) await lowAccount(page, `Tarjeta ${n}`);
	await waitBell(page, 'Avisos, 3 sin leer');
	await bell(page).click();
	const dismiss = list(page).getByRole('button', { name: /^Descartar/ });
	await expect(dismiss).toHaveCount(3);
	const ids = await list(page).locator('li button[data-id]').evaluateAll((bs) => bs.map((b) => (b as HTMLElement).dataset.id));
	expect(ids).toHaveLength(3);
	const focusedId = () => page.evaluate(() => document.activeElement?.getAttribute('data-id'));
	// Middle row: the focus goes to the next row.
	await dismiss.nth(1).focus();
	await page.keyboard.press('Enter');
	await expect(dismiss).toHaveCount(2);
	await expect.poll(focusedId).toBe(ids[2]);
	// Last row: nothing after it, so the previous row.
	await dismiss.last().focus();
	await page.keyboard.press('Enter');
	await expect(dismiss).toHaveCount(1);
	await expect.poll(focusedId).toBe(ids[0]);
	// Only row: the drawer itself.
	await dismiss.first().focus();
	await page.keyboard.press('Enter');
	await expect(dismiss).toHaveCount(0);
	await expect(list(page)).toBeFocused();
	for (let i = 0; i < 3; i++) {
		await page.keyboard.press('Tab');
		expect(await page.evaluate(() => !!document.activeElement?.closest('[role=dialog]'))).toBe(true);
	}
});
