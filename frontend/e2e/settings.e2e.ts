import { expect, test, type Page } from '@playwright/test';
import { ADMIN, PW, crToday, expectUniqueNames, HASH_WAIT, makeUser, signIn, sql, totp, uniq, crAt } from './helpers';

const post = async (page: Page, path: string, data: object) => {
	const res = await page.request.post(path, { data, headers: { origin: new URL(test.info().project.use.baseURL!).origin } });
	expect(res.ok(), await res.text()).toBe(true);
	return res.json();
};
const user = (page: Page, info: { project: { name: string } }, tag: string) => makeUser(page, uniq(`e2e-set-${tag}-${info.project.name}@example.test`));

test('tabs_keyboard', async ({ page }, info) => {
	await user(page, info, 'tabs');
	await page.goto('/settings');
	const tabs = page.getByRole('tab');
	await tabs.first().focus();
	await page.keyboard.press('ArrowRight');
	await expect(tabs.nth(1)).toBeFocused();
	await expect(tabs.nth(1)).toHaveAttribute('aria-selected', 'true');
	await expect(page).toHaveURL(/\?tab=general$/);
	await page.keyboard.press('ArrowLeft');
	await expect(tabs.first()).toHaveAttribute('aria-selected', 'true');
	await page.goto('/settings?tab=tokens');
	await expect(page.getByRole('tab', { name: 'API tokens' })).toHaveAttribute('aria-selected', 'true');
});

test('tokens_create_copy_revoke', async ({ page, context }, info) => {
	await context.grantPermissions(['clipboard-read', 'clipboard-write']);
	await user(page, info, 'tok');
	await page.goto('/settings?tab=tokens');
	const panel = page.getByRole('tabpanel', { name: 'API tokens' });
	await expect(panel.getByText('You have no tokens yet')).toBeVisible();
	await page.getByLabel('Token name').fill('claude-code');
	await expect(page.getByRole('checkbox', { name: /^Accounts/ })).not.toBeChecked();
	await page.getByRole('checkbox', { name: /^Delete/ }).check();
	await page.getByRole('button', { name: 'Create token' }).click();
	const dialog = page.getByRole('dialog', { name: 'Token created' });
	const token = await dialog.getByTestId('new-token').inputValue();
	expect(token).toMatch(/^cc_/);
	const origin = new URL(info.project.use.baseURL!).origin;
	await expect(dialog.getByTestId('mcp-command')).toHaveText(`claude mcp add --transport http coincraft ${origin}/mcp --header "Authorization: Bearer ${token}"`);
	// Closing without copying asks first; going back keeps the token.
	// Chromium makes a repeated Escape non-cancelable: the dialog must survive it and keep asking.
	await page.keyboard.press('Escape');
	await expect(dialog.getByText('You have not copied the token yet')).toBeVisible();
	await page.keyboard.press('Escape');
	await page.keyboard.press('Escape');
	await expect(dialog).toBeVisible();
	await expect(dialog.getByTestId('new-token')).toHaveValue(token);
	await dialog.getByRole('button', { name: 'Go back and copy' }).click();
	await dialog.getByRole('button', { name: 'Copy', exact: true }).click();
	await expect(dialog.getByRole('button', { name: 'Copied' })).toBeVisible();
	expect(await page.evaluate(() => navigator.clipboard.readText())).toBe(token);
	await dialog.getByRole('button', { name: 'Copy command' }).click();
	expect(await page.evaluate(() => navigator.clipboard.readText())).toContain(`${origin}/mcp`);
	await page.keyboard.press('Escape');
	await expect(dialog).toBeHidden();
	await expect(page.getByTestId('new-token')).toHaveCount(0);
	const row = panel.getByRole('listitem').filter({ hasText: 'claude-code' });
	await expect(row.getByText('Read', { exact: true })).toBeVisible();
	await expect(row.getByText('Delete', { exact: true })).toBeVisible();
	await expect(row.getByText('Last used: never')).toBeVisible();
	await expect(row.getByText(/^Expires \d\d\/\d\d\/\d\d$/)).toBeVisible();
	await row.getByRole('button', { name: /^Revoke token 1/ }).click();
	await page.getByRole('dialog', { name: 'Revoke "claude-code"' }).getByRole('button', { name: 'Revoke token' }).click();
	await expect(panel.getByText('You have no tokens yet')).toBeVisible();
});

test('general_shows_email', async ({ page }, info) => {
	const u = await user(page, info, 'email');
	await page.goto('/settings?tab=general');
	await expect(page.getByTestId('account-email')).toHaveText(u.email);
});

test('language_switch', async ({ page }, info) => {
	await user(page, info, 'lang');
	await page.goto('/settings?tab=general');
	await page.getByRole('radio', { name: 'Español' }).click();
	await expect(page.locator('nav a[href="/expenses"]')).toContainText('Gastos');
	await expect(page.locator('html')).toHaveAttribute('lang', 'es');
	await page.reload();
	await expect(page.locator('nav a[href="/expenses"]')).toContainText('Gastos');
	await expect(page.getByRole('radio', { name: 'Español' })).toHaveAttribute('aria-checked', 'true');
});

test('theme_choice_survives_login_page', async ({ page }, info) => {
	const u = await user(page, info, 'theme');
	await page.goto('/settings?tab=general');
	await page.getByRole('radio', { name: 'Light' }).click();
	await expect(page.locator('html')).not.toHaveClass(/dark/);
	await page.goto('/login');
	expect(await page.evaluate(() => localStorage.getItem('pw.theme'))).toBe('light');
	await signIn(page, u.email);
	await expect(page.locator('html')).not.toHaveClass(/dark/);
});

test('timezone_change', async ({ page }, info) => {
	await user(page, info, 'tz');
	const account = (await post(page, '/api/accounts', { name: 'E2E CRC', currency: 'CRC', type: 'bank', initial_balance: '0' })) as { id: string };
	await post(page, '/api/entries', { kind: 'expense', amount: '5', account_id: account.id, occurred_at: crAt('00:10'), description: 'E2E tz', idempotency_key: crypto.randomUUID() });
	await page.goto('/expenses');
	await expect(page.getByRole('button', { name: /E2E tz/ })).toContainText('00:10');
	await page.goto('/settings?tab=general');
	await page.getByLabel('Time zone').selectOption('America/New_York');
	await page.getByRole('button', { name: 'Save', exact: true }).click();
	await expect(page.getByRole('status')).toHaveText('Saved.');
	await page.goto('/expenses');
	// 00:10 in Costa Rica (UTC-6) is 01:10 or 02:10 in New York depending on daylight saving.
	await expect(page.getByRole('button', { name: /E2E tz/ })).toContainText(/0[12]:10/);
});

test('totp_disable', async ({ page }, info) => {
	await user(page, info, 'totp');
	await page.goto('/settings?tab=security');
	const foreign: string[] = [];
	page.on('request', (r) => {
		if (new URL(r.url()).origin !== new URL(page.url()).origin) foreign.push(r.url());
	});
	await page.getByRole('button', { name: 'Set up' }).click();
	await expect(page.getByRole('img', { name: 'Scan this QR code with your authenticator app' }).locator('svg')).toBeVisible();
	await expect(page.getByRole('button', { name: 'Copy', exact: true })).toBeVisible();
	const secret = await page.getByTestId('totp-secret').innerText();
	expect(secret).toMatch(/^[A-Z2-7]+$/);
	expect(foreign).toEqual([]);
	await page.getByLabel('Code', { exact: true }).fill(totp(secret));
	await page.getByLabel('Confirm with your password').fill(PW);
	await page.getByRole('button', { name: 'Enable' }).click();
	await expect(page.getByText('Enabled.')).toBeVisible(HASH_WAIT);
	await page.getByLabel('Confirm with your password').fill(PW);
	// The enabling code is spent; the next 30 s window is accepted.
	await page.getByLabel('Authenticator or recovery code').fill(totp(secret, Date.now() + 30_000));
	await page.getByRole('button', { name: 'Disable two-factor' }).click();
	await expect(page.getByRole('button', { name: 'Set up' })).toBeVisible(HASH_WAIT);
	expect((await (await page.request.get('/api/me')).json()).totp_enabled).toBe(false);
});

test('session_button_names_unique', async ({ page, playwright }, info) => {
	const u = await user(page, info, 'sess');
	const baseURL = info.project.use.baseURL!;
	const userAgent = await page.evaluate(() => navigator.userAgent);
	// Same user agent, same minute: only the row number tells the buttons apart.
	for (let i = 0; i < 2; i++) {
		const rq = await playwright.request.newContext({ baseURL, userAgent });
		expect((await rq.post('/api/auth/login', { data: { email: u.email, password: PW }, headers: { origin: baseURL } })).ok()).toBe(true);
		await rq.dispose();
	}
	await page.goto('/settings?tab=security');
	await expect(page.getByText('(this one)')).toBeVisible();
	const buttons = page.getByRole('tabpanel', { name: 'Security' }).getByRole('button', { name: /^Sign out session \d+/ });
	await expectUniqueNames(buttons, 2);
});

test('category_crud', async ({ page }, info) => {
	await user(page, info, 'cat');
	const account = (await post(page, '/api/accounts', { name: 'E2E CRC', currency: 'CRC', type: 'bank', initial_balance: '0' })) as { id: string };
	await page.goto('/settings?tab=categories');
	await page.getByRole('button', { name: 'New category' }).click();
	await page.getByLabel('Name', { exact: true }).fill('Mascotas');
	await page.getByRole('button', { name: /^Tag tag$/ }).click();
	const picker = page.getByRole('dialog', { name: 'Choose icon' });
	await picker.getByRole('searchbox').fill('health');
	await picker.getByRole('radio', { name: 'Health' }).click();
	await picker.getByRole('button', { name: 'Use this icon' }).click();
	await page.getByRole('radio', { name: '#ec4899' }).click();
	await page.getByRole('button', { name: 'Save', exact: true }).click();
	await expect(page.getByText('Mascotas')).toBeVisible();
	const cats = (await (await page.request.get('/api/categories')).json()) as { id: string; name: string; icon: string; color: string }[];
	const pet = cats.find((c) => c.name === 'Mascotas')!;
	expect([pet.icon, pet.color]).toEqual(['heart-pulse', '#ec4899']);

	await page.getByRole('button', { name: 'Edit Mascotas' }).click();
	await page.getByLabel('Name', { exact: true }).fill('Mascotas 2');
	await page.getByRole('button', { name: 'Save', exact: true }).click();
	await expect(page.getByText('Mascotas 2')).toBeVisible();

	await post(page, '/api/entries', { kind: 'expense', amount: '3', account_id: account.id, category_id: pet.id, occurred_at: crAt('00:10'), description: 'E2E pet', idempotency_key: crypto.randomUUID() });
	await page.goto('/expenses');
	await page.getByRole('button', { name: 'New entry' }).click();
	const dialog = page.getByRole('dialog');
	await expect(dialog.getByRole('radio', { name: 'Mascotas 2' })).toBeVisible();
	await page.keyboard.press('Escape');
});

test('category_archive_keeps_old_entries', async ({ page }, info) => {
	await user(page, info, 'arch');
	const account = (await post(page, '/api/accounts', { name: 'E2E CRC', currency: 'CRC', type: 'bank', initial_balance: '0' })) as { id: string };
	const pet = (await post(page, '/api/categories', { name: 'Mascotas 2', kind: 'expense' })) as { id: string };
	await post(page, '/api/entries', { kind: 'expense', amount: '3', account_id: account.id, category_id: pet.id, occurred_at: crAt('00:10'), description: 'E2E pet', idempotency_key: crypto.randomUUID() });
	await page.goto('/settings?tab=categories');
	await page.getByRole('button', { name: 'Archive Mascotas 2' }).click();
	await expect(page.getByRole('button', { name: 'Restore Mascotas 2' })).toBeVisible();
	await page.goto('/expenses');
	await expect(page.getByRole('button', { name: /E2E pet/ })).toBeVisible();
	await page.getByRole('button', { name: 'New entry' }).click();
	await expect(page.getByRole('dialog').getByRole('radio', { name: 'Mascotas 2' })).toHaveCount(0);

	// In use: cannot be deleted, only archived.
	await page.keyboard.press('Escape');
	await page.goto('/settings?tab=categories');
	page.once('dialog', (d) => d.accept());
	await page.getByRole('button', { name: 'Delete Mascotas 2' }).click();
	await expect(page.getByRole('alert')).toHaveText('Entries use this category. Archive it instead.');
});

test('tags_crud', async ({ page }, info) => {
	await user(page, info, 'tag');
	await page.goto('/settings?tab=categories');
	await page.getByLabel('Tag name').fill('viaje');
	await page.getByRole('button', { name: 'New tag' }).click();
	await expect(page.getByText('viaje', { exact: true })).toBeVisible();
	await page.getByRole('button', { name: 'Edit viaje', exact: true }).click();
	await page.getByRole('listitem').getByLabel('Tag name').fill('viajes');
	await page.getByRole('button', { name: 'Save', exact: true }).click();
	await page.getByRole('button', { name: 'Archive viajes' }).click();
	await expect(page.getByRole('button', { name: 'Restore viajes' })).toBeVisible();
	page.once('dialog', (d) => d.accept());
	await page.getByRole('button', { name: 'Delete viajes' }).click();
	await expect(page.getByText('viajes')).toHaveCount(0);
});

test('system_category_readonly', async ({ page }, info) => {
	await user(page, info, 'sys');
	await page.goto('/settings?tab=categories');
	const row = page.getByRole('listitem').filter({ hasText: 'Shared' });
	await expect(row).toContainText('Built in');
	await expect(row.getByRole('button')).toHaveCount(0);
});

test('admin_tab_hidden_for_user', async ({ page }, info) => {
	await user(page, info, 'noadmin');
	await page.goto('/settings?tab=admin');
	await expect(page.getByRole('tab', { name: 'Administration' })).toHaveCount(0);
	await expect(page.getByRole('tab', { name: 'Profile' })).toHaveAttribute('aria-selected', 'true');
	await signIn(page, ADMIN);
	await page.goto('/settings');
	await expect(page.getByRole('tab', { name: 'Administration' })).toBeVisible();
});

test('import_poll_keeps_action_error', async ({ page }, info) => {
	await user(page, info, 'poll');
	const baseURL = info.project.use.baseURL!;
	const put = await page.request.put('/api/me/secrets/import_token', { data: { value: 'e2e-mock-token' }, headers: { origin: baseURL } });
	expect(put.ok()).toBe(true);
	let polls = 0;
	const running = { id: crypto.randomUUID(), status: 'running', stage: 'entries', counts: {}, report: null, started: 'x' };
	await page.route('**/api/import/runs/latest', (route) => {
		// The first read (page load) fails, so a stale poll error exists when the user acts.
		polls++;
		return polls === 1 ? route.fulfill({ status: 500, contentType: 'application/json', body: '{"code":"internal","message":"x"}' }) : route.fulfill({ json: running });
	});
	await page.route('**/api/import/preview', (route) => route.fulfill({ json: { accounts: [], categories: [], tags: 0 } }));
	await page.route('**/api/import/runs', (route) => (route.request().method() === 'POST' ? route.fulfill({ status: 401, contentType: 'application/json', body: '{"code":"import_token_rejected","message":"x"}' }) : route.continue()));
	await page.goto('/import');
	await page.getByRole('button', { name: 'Check source' }).click();
	await page.getByRole('button', { name: 'Start import' }).click();
	const rejected = page.getByRole('alert').filter({ hasText: 'The source rejected the token' });
	await expect(rejected).toBeVisible();
	// start's own refresh answers "running", then the 2 s poll fires: the user's error must survive both.
	await expect.poll(() => polls, { timeout: 10_000 }).toBeGreaterThanOrEqual(3);
	await expect(rejected).toBeVisible();
});

test('category_rename_keeps_imported_icon_and_colour', async ({ page }, info) => {
	await user(page, info, 'imp');
	// Off-palette colour and an icon the picker does not know, like an externally imported category: the API refuses to create it, so seed the icon in SQL.
	const c = (await post(page, '/api/categories', { name: 'Importada', kind: 'expense', color: '#123abc' })) as { id: string };
	sql(`UPDATE category SET icon = 'some-old-icon' WHERE id = '${c.id}'`);
	await page.goto('/settings?tab=categories');
	await page.getByRole('button', { name: 'Edit Importada' }).click();
	await expect(page.getByRole('radio', { name: '#123abc' })).toHaveAttribute('aria-checked', 'true');
	await expect(page.getByRole('button', { name: 'Imported: «some-old-icon»' })).toBeVisible();
	await page.getByRole('button', { name: 'Imported: «some-old-icon»' }).click();
	const picker = page.getByRole('dialog', { name: 'Choose icon' });
	await expect(picker.getByText('Current icon: «some-old-icon»')).toBeVisible();
	await expect(picker.getByRole('radio', { checked: true })).toHaveCount(0);
	await expect(picker.getByRole('button', { name: 'Use this icon' })).toBeDisabled();
	await picker.getByRole('button', { name: 'Cancel' }).click();
	await page.getByLabel('Name', { exact: true }).fill('Renombrada');
	await page.getByRole('button', { name: 'Save', exact: true }).click();
	await expect(page.getByText('Renombrada')).toBeVisible();
	const cats = (await (await page.request.get('/api/categories')).json()) as { id: string; name: string; icon: string; color: string }[];
	expect(cats.find((x) => x.id === c.id)).toMatchObject({ name: 'Renombrada', icon: 'some-old-icon', color: '#123abc' });
});

test('totp_disable_wrong_password', async ({ page }, info) => {
	await user(page, info, 'totpbad');
	await page.goto('/settings?tab=security');
	await page.getByRole('button', { name: 'Set up' }).click();
	const secret = await page.getByTestId('totp-secret').innerText();
	await page.getByLabel('Code', { exact: true }).fill(totp(secret));
	await page.getByLabel('Confirm with your password').fill(PW);
	await page.getByRole('button', { name: 'Enable' }).click();
	await expect(page.getByText('Enabled.')).toBeVisible(HASH_WAIT);
	const field = page.getByLabel('Confirm with your password');
	await field.fill('not my password at all');
	await page.getByLabel('Authenticator or recovery code').fill('000000');
	await page.getByRole('button', { name: 'Disable two-factor' }).click();
	await expect(page.getByRole('alert')).toHaveText('Wrong email, password or code.', HASH_WAIT);
	await expect(field).toHaveValue('');
	expect((await (await page.request.get('/api/me')).json()).totp_enabled).toBe(true);
});

test('sign_out_everywhere', async ({ page, playwright }, info) => {
	const u = await user(page, info, 'all');
	const baseURL = info.project.use.baseURL!;
	const other = await playwright.request.newContext({ baseURL });
	expect((await other.post('/api/auth/login', { data: { email: u.email, password: PW }, headers: { origin: baseURL } })).ok()).toBe(true);
	expect((await other.get('/api/me')).status()).toBe(200);
	await page.goto('/settings?tab=security');
	await expect(page.getByRole('button', { name: /^Sign out session / })).toHaveCount(1, HASH_WAIT);
	await page.getByRole('button', { name: 'Sign out everywhere' }).click();
	await expect(page).toHaveURL(/\/login$/, HASH_WAIT);
	expect((await other.get('/api/me')).status()).toBe(401);
	await other.dispose();
});

test('sign_out_everywhere_partial_failure_keeps_user_signed_in', async ({ page, playwright }, info) => {
	const u = await user(page, info, 'allfail');
	const baseURL = info.project.use.baseURL!;
	const other = await playwright.request.newContext({ baseURL });
	await other.post('/api/auth/login', { data: { email: u.email, password: PW }, headers: { origin: baseURL } });
	await page.goto('/settings?tab=security');
	await expect(page.getByRole('button', { name: /^Sign out session / })).toHaveCount(1);
	await page.route('**/api/me/sessions/*', (route) => (route.request().method() === 'DELETE' ? route.fulfill({ status: 500, contentType: 'application/json', body: '{"code":"internal","message":"x"}' }) : route.continue()));
	await page.getByRole('button', { name: 'Sign out everywhere' }).click();
	await expect(page.getByRole('alert')).toHaveText('Something went wrong.');
	await expect(page).toHaveURL(/tab=security/);
	expect((await page.request.get('/api/me')).status()).toBe(200);
	await other.dispose();
});

test('settings_side_nav_at_desktop', async ({ page }, info) => {
	test.skip(info.project.name !== 'desktop', 'the vertical nav is the lg layout');
	await signIn(page);
	await page.goto('/settings');
	const tabs = page.getByRole('tab');
	await expect(tabs).toHaveCount(12);
	const boxes = await tabs.evaluateAll((els) => els.map((e) => e.getBoundingClientRect()));
	// Stacked: every tab is fully on screen and below the previous one.
	for (const [i, b] of boxes.entries()) {
		expect(b.right).toBeLessThanOrEqual(1440);
		if (i) expect(b.top).toBeGreaterThan(boxes[i - 1].top);
	}
	await tabs.first().focus();
	await page.keyboard.press('ArrowDown');
	await expect(tabs.nth(1)).toHaveAttribute('aria-selected', 'true');
});

test('active_tab_scrolled_into_view_on_phone', async ({ page }, info) => {
	test.skip(info.project.name !== 'mobile', 'the horizontal strip is the phone layout');
	await signIn(page);
	await page.goto('/settings?tab=admin');
	const box = await page.getByRole('tab', { name: 'Administration' }).boundingBox();
	expect(box!.x + box!.width).toBeLessThanOrEqual(390 + 1);
	expect(box!.x).toBeGreaterThanOrEqual(0);
});

test.describe('Spanish phone', () => {
	test.use({ locale: 'es-CR' });
	test('tab_deep_links_in_view_es', async ({ page }, info) => {
		test.skip(info.project.name !== 'mobile', 'the horizontal strip is the phone layout');
		await makeUser(page, uniq(`e2e-set-es-${info.project.name}@example.test`), 'es');
		for (const tab of ['tokens', 'import', 'accounts']) {
			await page.goto(`/settings?tab=${tab}`);
			const active = page.getByRole('tab', { selected: true });
			// Fonts and the Spanish labels settle after first paint; the tab must still end up fully on screen.
			await expect.poll(async () => {
				const b = (await active.boundingBox())!;
				return b.x >= 0 && b.x + b.width <= 390 + 1;
			}).toBe(true);
		}
	});
});

test('import_start_shows_report', async ({ page }, info) => {
	await user(page, info, 'rep');
	const baseURL = info.project.use.baseURL!;
	expect((await page.request.put('/api/me/secrets/import_token', { data: { value: 'x' }, headers: { origin: baseURL } })).ok()).toBe(true);
	const base = { id: crypto.randomUUID(), counts: {}, started: 'x' };
	const report = { main: 'CRC', ok: true, balances: [], entry_counts: [], months: { checked: 3, mismatches: [], mismatches_total: 0 }, skipped: {}, unpaired: 0, gone_at_source: 0, not_fetched: 0 };
	let started = false;
	await page.route('**/api/import/runs/latest', (route) => (started ? route.fulfill({ json: { ...base, status: 'done', stage: 'report', report } }) : route.fulfill({ status: 404, contentType: 'application/json', body: '{"code":"not_found","message":"x"}' })));
	await page.route('**/api/import/preview', (route) => route.fulfill({ json: { accounts: [{ source_id: 'a', name: 'Cash', currency: 'CRC', supported: true, imported: false }, { source_id: 'b', name: 'BTC', currency: 'BTC', supported: false, imported: false }], categories: [], tags: 0 } }));
	await page.route('**/api/import/runs', (route) => {
		if (route.request().method() !== 'POST') return route.continue();
		started = true;
		return route.fulfill({ json: { ...base, status: 'running', stage: 'accounts', report: null } });
	});
	await page.goto('/import');
	await page.getByRole('button', { name: 'Check source' }).click();
	await expect(page.getByRole('heading', { name: 'Accounts · 2 found' })).toBeVisible();
	await expect(page.getByText('Ready', { exact: true })).toBeVisible();
	await page.getByRole('button', { name: 'Start import' }).click();
	await expect(page.getByText('Everything matches the source')).toBeVisible({ timeout: 10_000 });
	// The mapping form gives way to the report.
	await expect(page.getByRole('heading', { name: 'Accounts · 2 found' })).toHaveCount(0);
	await expect(page.getByRole('button', { name: 'Run again' })).toBeEnabled();
});

test('import_services_tab_names_the_provider_and_links_its_help', async ({ page }, info) => {
	await user(page, info, 'help');
	await page.goto('/settings?tab=import');
	await expect(page.getByRole('tab', { name: 'Import services', selected: true })).toBeVisible();
	await expect(page.getByText('How to get the token')).toBeVisible();
	const link = page.getByRole('link', { name: 'How do I get the token?' });
	await expect(link).toHaveAttribute('href', /^https:\/\//);
	await page.route('**/api/import/providers', async (route) => {
		const res = await route.fetch();
		await route.fulfill({ response: res, json: (await res.json()).map((p: object) => ({ ...p, help_url: 'https://help.example/token' })) });
	});
	await page.reload();
	await expect(link).toHaveAttribute('href', 'https://help.example/token');
});

test('admin_manual_eur_rate', async ({ page }) => {
	await signIn(page, ADMIN);
	await page.goto('/settings?tab=admin');
	const form = page.locator('form', { hasText: 'Manual rate' });
	await form.getByLabel('Currency').selectOption('EUR');
	// Far future: the admin screen shows the latest EUR day, which a fetched (Hacienda) row dated today would otherwise win on a reused DB.
	await form.getByLabel('Day').fill('2099-12-31');
	await form.getByLabel('Buy').fill('600.5');
	await form.getByRole('button', { name: 'Save' }).click();
	await expect(page.getByText(/^EUR · 2099-12-31 · buy 600\.5/)).toBeVisible();
});

test('profile_is_the_default_tab_and_name_saves', async ({ page }, info) => {
	const u = await user(page, info, 'name');
	await page.goto('/settings');
	await expect(page.getByRole('tab', { name: 'Profile' })).toHaveAttribute('aria-selected', 'true');
	await expect(page.getByTestId('profile-email')).toHaveText(u.email);
	const field = page.getByLabel('Display name');
	await field.fill('  Ana Mora ');
	await page.getByRole('button', { name: 'Save', exact: true }).click();
	await expect(page.getByRole('status')).toHaveText('Saved.');
	await expect(page.getByTestId('nav-user')).toHaveText('Ana Mora');
	await expect(page.getByTestId('nav-user').locator('xpath=preceding-sibling::span')).toHaveText('AM');
	await page.reload();
	await expect(field).toHaveValue('Ana Mora');
	expect((await (await page.request.get('/api/me')).json()).display_name).toBe('Ana Mora');
});

test('profile_email_change_then_sign_in_with_the_new_one', async ({ page, playwright }, info) => {
	const u = await user(page, info, 'mail');
	const baseURL = info.project.use.baseURL!;
	const other = await playwright.request.newContext({ baseURL });
	expect((await other.post('/api/auth/login', { data: { email: u.email, password: PW }, headers: { origin: baseURL } })).ok()).toBe(true);
	const next = uniq(`e2e-set-mail2-${info.project.name}@example.test`);
	await page.goto('/settings');
	await page.getByRole('button', { name: 'Change email' }).click();
	const dialog = page.getByRole('dialog', { name: 'Change email' });
	await dialog.getByLabel('New email', { exact: true }).fill(next);
	await dialog.getByLabel('Confirm new email').fill(`x-${next}`);
	await dialog.getByLabel('Current password').fill(PW);
	await dialog.getByRole('button', { name: 'Change', exact: true }).click();
	await expect(dialog.getByRole('alert')).toHaveText('The two emails do not match.');
	await dialog.getByLabel('Confirm new email').fill(next);
	await dialog.getByRole('button', { name: 'Change', exact: true }).click();
	await expect(dialog).toBeHidden(HASH_WAIT);
	await expect(page.getByRole('status').filter({ hasText: 'Email changed' })).toContainText(next);
	await expect(page.getByTestId('profile-email')).toHaveText(next);
	expect((await other.get('/api/me')).status()).toBe(401);
	expect((await page.request.get('/api/me')).status()).toBe(200);
	await other.dispose();
	await page.context().clearCookies();
	await signIn(page, next);
});

test('profile_email_change_needs_the_code_with_two_factor', async ({ page }, info) => {
	await user(page, info, 'mail2fa');
	await page.goto('/settings?tab=security');
	await page.getByRole('button', { name: 'Set up' }).click();
	const secret = await page.getByTestId('totp-secret').innerText();
	await page.getByLabel('Code', { exact: true }).fill(totp(secret));
	await page.getByLabel('Confirm with your password').fill(PW);
	await page.getByRole('button', { name: 'Enable' }).click();
	await expect(page.getByText('Enabled.')).toBeVisible(HASH_WAIT);
	const next = uniq(`e2e-set-mail3-${info.project.name}@example.test`);
	await page.goto('/settings?tab=profile');
	await page.getByRole('button', { name: 'Change email' }).click();
	const dialog = page.getByRole('dialog', { name: 'Change email' });
	await dialog.getByLabel('New email', { exact: true }).fill(next);
	await dialog.getByLabel('Confirm new email').fill(next);
	await dialog.getByLabel('Current password').fill(PW);
	const code = dialog.getByLabel('Two-step verification code');
	await code.fill('000000');
	await dialog.getByRole('button', { name: 'Change', exact: true }).click();
	await expect(dialog.getByRole('alert')).toHaveText('The verification code is not valid.', HASH_WAIT);
	await expect(dialog.getByLabel('Current password')).toHaveValue('');
	await dialog.getByLabel('Current password').fill(PW);
	// The code used to enable 2FA is spent; the next 30 s window is accepted.
	await code.fill(totp(secret, Date.now() + 30_000));
	await dialog.getByRole('button', { name: 'Change', exact: true }).click();
	await expect(dialog).toBeHidden(HASH_WAIT);
	await expect(page.getByTestId('profile-email')).toHaveText(next);
});

test('profile_password_change_from_the_profile_tab', async ({ page }, info) => {
	const u = await user(page, info, 'pwd');
	await page.goto('/settings?tab=profile');
	await page.getByLabel('Current password').fill(PW);
	await page.getByLabel('New password').fill('orange piano river ninety');
	await page.getByRole('button', { name: 'Change password' }).click();
	await expect(page.getByRole('status')).toHaveText('Password changed. Other sessions were signed out.', HASH_WAIT);
	await page.context().clearCookies();
	await signIn(page, u.email, 'orange piano river ninety');
});

test('about_version_and_admin_diagnostics_and_mcp_switch', async ({ page }, info) => {
	await signIn(page);
	await page.goto('/settings?tab=admin');
	await expect(page.getByTestId('about')).toContainText(/Version \d+\.\d+\.\d+ · build \S+/);
	const diag = page.getByTestId('admin-diagnostics');
	await expect(diag).toContainText('Client IP (derived)');
	await expect(page.getByTestId('diag-ip')).not.toBeEmpty();
	// The switch is instance-wide: toggle it from one project only so the two never race.
	test.skip(info.project.name !== 'desktop', 'instance-wide switch');
	const mcp = page.getByRole('checkbox', { name: 'MCP enabled' });
	await expect(mcp).toBeChecked();
	await mcp.uncheck();
	await expect.poll(async () => (await page.request.get('/api/admin/mcp')).json()).toEqual({ enabled: false });
	await mcp.check();
	await expect.poll(async () => (await page.request.get('/api/admin/mcp')).json()).toEqual({ enabled: true });
});

test('about_tab_version_notes_status_and_footer_link', async ({ page }) => {
	await signIn(page);
	await page.goto('/settings?tab=profile');
	await page.getByTestId('about').click();
	await expect(page).toHaveURL(/tab=about/);
	await expect(page.getByTestId('about-version')).toHaveText(/^\d+\.\d+\.\d+$/);
	await expect(page.getByTestId('about-commit')).not.toBeEmpty();
	const status = page.locator('#status');
	await expect(status).toContainText('Operational');
	await expect(status).toContainText('Connected');
	// The installed version's CHANGELOG section: collapsed to two items per group, expandable.
	const notes = page.locator('#notes-body');
	await expect(notes).toHaveAttribute('lang', 'en');
	const more = page.getByRole('button', { name: /^Show the \d+ remaining changes$/ });
	const collapsed = await notes.getByRole('listitem').count();
	await more.click();
	expect(await notes.getByRole('listitem').count()).toBeGreaterThan(collapsed);
	await expect(page.getByRole('button', { name: 'Show less' })).toHaveAttribute('aria-expanded', 'true');
	await expect(page.getByRole('link', { name: /Documentation/ })).toHaveAttribute('target', '_blank');
	await expect(page.getByRole('link', { name: /Repository/ })).toHaveAttribute('rel', /noopener/);
	await expect(page.getByTestId('about')).toHaveCount(0);
	expect(await page.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth)).toBe(true);
	// The public health answer stays exactly these three fields.
	const health = await page.request.get('/api/health');
	expect(Object.keys(await health.json())).toEqual(['status', 'db', 'version']);
});

test('about_shows_the_database_as_failing_when_the_server_answers_500', async ({ page }) => {
	await signIn(page);
	await page.route('**/api/about', (r) => r.fulfill({ status: 500, contentType: 'application/json', body: '{"code":"internal"}' }));
	await page.goto('/settings?tab=about');
	await expect(page.locator('#status')).toContainText('Failing');
	await expect(page.locator('#status')).toContainText('The app responds, but the database does not');
	await expect(page.locator('#status')).not.toContainText('Not checked');
	await expect(page.locator('#status')).toContainText('Connected');
	await expect(page.locator('#status')).not.toContainText('No connection');
});

test('about_does_not_blame_the_database_for_a_502', async ({ page }) => {
	await signIn(page);
	await page.route('**/api/about', (r) => r.fulfill({ status: 502, contentType: 'text/plain', body: 'Bad Gateway' }));
	await page.goto('/settings?tab=about');
	await expect(page.locator('#status')).toContainText('Not checked');
	await expect(page.locator('#status')).not.toContainText('Failing');
});
