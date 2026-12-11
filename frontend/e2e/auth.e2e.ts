import { expect, test, type Browser, type Page, type TestInfo } from '@playwright/test';
import { ADMIN, PW, expectUniqueNames, HASH_WAIT, signIn, totp } from './helpers';

const NEW_PW = 'violet tractor lagoon sixty';

/** Admin creates an invite; a fresh browser accepts it and lands signed in. */
async function invitedUser(page: Page, browser: Browser, info: TestInfo) {
	await signIn(page);
	await page.goto('/settings');
	await page.getByRole('tab', { name: 'Administration' }).click();
	await page.getByRole('button', { name: 'Create invite (7 days)' }).click();
	const link = await page.getByTestId('invite-link').innerText();

	const ctx = await browser.newContext({ viewport: page.viewportSize()!, locale: 'en-US' });
	const p2 = await ctx.newPage();
	const email = `e2e-${info.project.name}-${Date.now()}@example.test`;
	await p2.goto(link.replace(/^https?:\/\/[^/]+/, ''));
	await p2.getByLabel('Email').fill(email);
	await p2.getByLabel('Password').fill(NEW_PW);
	await p2.getByRole('button', { name: 'Create account' }).click();
	await expect(p2.getByTestId('headline')).toBeVisible(HASH_WAIT);
	// Row buttons are named after their row, so a screen reader can tell them apart.
	await page.reload();
	await page.getByRole('tab', { name: 'Administration' }).click();
	await expect(page.getByRole('tabpanel', { name: 'Administration' }).getByRole('button', { name: `Disable ${email}` })).toBeVisible();
	return { ctx, p2, email };
}

test('unauthenticated home goes to login', async ({ page }) => {
	await page.goto('/');
	await expect(page).toHaveURL(/\/login$/);
});

test('wrong password shows generic error', async ({ page }) => {
	await page.goto('/login');
	await page.getByLabel('Email').fill(`nobody-${crypto.randomUUID()}@example.test`);
	await page.getByLabel('Password').fill('not the password at all');
	await page.getByRole('button', { name: 'Sign in' }).click();
	await expect(page.getByRole('alert')).toHaveText('Wrong email, password or code.', HASH_WAIT);
});

test('expired session goes to login', async ({ page, context }) => {
	await signIn(page);
	await context.clearCookies();
	await page.goto('/settings');
	await expect(page).toHaveURL(/\/login$/);
});

test('setup-2fa profile request redirects an expired session to login', async ({ page }) => {
	await signIn(page);
	await page.route('**/api/me', (route) =>
		route.fulfill({ status: 401, contentType: 'application/json', body: JSON.stringify({ code: 'unauthorized', message: 'Unauthorized' }) })
	);

	const profile = page.waitForResponse((response) => new URL(response.url()).pathname === '/api/me' && response.request().method() === 'GET');
	await page.goto('/setup-2fa');
	await profile;
	await expect(page).toHaveURL(/\/login$/);
});

test('excluded-account PATCH from the period panel redirects an expired session to login', async ({ page }) => {
	await signIn(page);
	const accountResponse = await page.request.post('/api/accounts', {
		data: { name: 'E2E auth redirect', currency: 'CRC', type: 'bank', initial_balance: '0' },
		headers: { origin: new URL(page.url()).origin }
	});
	expect(accountResponse.ok(), await accountResponse.text()).toBe(true);

	await page.route('**/api/me', (route) => {
		if (route.request().method() === 'PATCH') {
			return route.fulfill({ status: 401, contentType: 'application/json', body: JSON.stringify({ code: 'unauthorized', message: 'Unauthorized' }) });
		}
		return route.continue();
	});
	await page.goto('/expenses');
	await page.locator('header button[aria-controls="accounts-panel"]:visible').first().click();
	const panel = page.getByRole('dialog', { name: 'Period and accounts' });
	const patch = page.waitForResponse((response) => new URL(response.url()).pathname === '/api/me' && response.request().method() === 'PATCH');
	await panel.getByRole('switch', { name: 'Include E2E auth redirect' }).first().click();
	await patch;
	await expect(page).toHaveURL(/\/login$/);
});

test('admin invites a user who signs up; credential is write-only', async ({ page, browser }, info) => {
	const { ctx, p2 } = await invitedUser(page, browser, info);
	await p2.goto('/settings');
	await expect(p2).toHaveTitle('Settings · CoinCraft');
	await p2.getByRole('tab', { name: 'API tokens' }).click();
	// Two tokens with the same name, made within the same minute, still get distinct button names.
	for (let i = 1; i <= 2; i++) {
		await p2.getByLabel('Token name').fill('ci');
		await p2.getByRole('button', { name: 'Create token' }).click();
		await p2.getByRole('button', { name: 'Done' }).click();
		await p2.getByRole('button', { name: 'Close without copying' }).click();
		await expect(p2.getByRole('tabpanel', { name: 'API tokens' }).getByText('ci', { exact: true })).toHaveCount(i);
	}
	await expect(p2.getByLabel('Token name')).toHaveValue('');
	await expectUniqueNames(p2.getByRole('tabpanel', { name: 'API tokens' }).getByRole('button', { name: /^Revoke / }), 2);
	// A non-admin gets neither the admin tab nor its panel; every tab controls a rendered panel.
	await expect(p2.getByRole('tab')).toHaveCount(11);
	await expect(p2.locator('#panel-admin')).toHaveCount(0);
	for (const tab of await p2.getByRole('tab').all()) await expect(p2.locator(`#${await tab.getAttribute('aria-controls')}`)).toHaveCount(1);
	await p2.getByRole('tab', { name: 'Import services' }).click();
	await expect(p2.getByRole('tabpanel', { name: 'Import services' })).toBeVisible();
	const field = p2.locator('[data-kind="import_token"]');
	await field.getByRole('button', { name: 'Set' }).click();
	await field.getByLabel(/^Token for /).fill('canary-e2e-value');
	await field.getByRole('button', { name: 'Save' }).click();
	await expect(field.getByText(/^Set · updated \d\d\/\d\d\/\d\d \d\d:\d\d$/)).toBeVisible();
	await expect(p2.locator('body')).not.toContainText('canary-e2e-value');
	await ctx.close();
});

test('user enables TOTP, then sign-in asks for the code', async ({ page, browser }, info) => {
	const { ctx, p2, email } = await invitedUser(page, browser, info);
	await p2.goto('/settings?tab=security');
	await p2.getByRole('button', { name: 'Set up' }).click();
	const secret = await p2.getByTestId('totp-secret').innerText();
	await p2.getByLabel('Code', { exact: true }).fill(totp(secret));
	await p2.getByLabel('Confirm with your password').fill(NEW_PW);
	await p2.getByRole('button', { name: 'Enable' }).click();
	await expect(p2.getByText('Enabled.')).toBeVisible(HASH_WAIT);
	await expect(p2.getByText('Save these recovery codes now')).toBeVisible();

	await ctx.clearCookies();
	await p2.goto('/login');
	await p2.getByLabel('Email').fill(email);
	await p2.getByLabel('Password').fill(NEW_PW);
	await p2.getByRole('button', { name: 'Sign in' }).click();
	// The enable code's time step is spent; the next step is inside the server's ±1 skew.
	await p2.getByLabel('Authentication code').fill(totp(secret, Date.now() + 30_000));
	await p2.getByRole('button', { name: 'Sign in' }).click();
	await expect(p2.getByTestId('headline')).toBeVisible(HASH_WAIT);
	await ctx.close();
});

test('a wrong typed password shows the error and keeps the user on settings', async ({ page, browser }, info) => {
	const { ctx, p2 } = await invitedUser(page, browser, info);
	await p2.goto('/settings?tab=profile');
	await p2.getByLabel('Current password').fill('not my password at all');
	await p2.getByLabel('New password').fill('orange piano river ninety');
	await p2.getByRole('button', { name: 'Change password' }).click();
	await expect(p2.getByRole('alert')).toHaveText('Wrong email, password or code.', HASH_WAIT);
	await expect(p2).toHaveURL(/\/settings(\?.*)?$/);

	await p2.getByRole('tab', { name: 'Security' }).click();
	await p2.getByRole('button', { name: 'Set up' }).click();
	const secret = await p2.getByTestId('totp-secret').innerText();
	await p2.getByLabel('Code', { exact: true }).fill(totp(secret));
	await p2.getByLabel('Confirm with your password').fill('not my password at all');
	await p2.getByRole('button', { name: 'Enable' }).click();
	await expect(p2.getByRole('alert').filter({ hasText: 'Wrong email, password or code.' })).toHaveCount(1, HASH_WAIT);
	await expect(p2).toHaveURL(/\/settings(\?.*)?$/);
	await ctx.close();
});

test('row buttons in admin lists have unique accessible names', async ({ page, playwright }) => {
	// Two more admin sessions from the same user agent, so the list has rows to tell apart
	// even on a fresh DB or when this test runs alone.
	const baseURL = test.info().project.use.baseURL!;
	const userAgent = await page.evaluate(() => navigator.userAgent);
	for (let i = 0; i < 2; i++) {
		const rq = await playwright.request.newContext({ baseURL, userAgent });
		expect((await rq.post('/api/auth/login', { data: { email: ADMIN, password: PW }, headers: { origin: baseURL } })).ok()).toBe(true);
		await rq.dispose();
	}
	await signIn(page);
	await page.goto('/settings?tab=security');
	await expect(page.getByText('(this one)')).toBeVisible();
	for (const tab of await page.getByRole('tab').all()) await expect(page.locator(`#${await tab.getAttribute('aria-controls')}`)).toHaveCount(1);
	// Parallel workers leave several sessions from the same browser, often in the same minute.
	await expectUniqueNames(page.getByRole('tabpanel', { name: 'Security' }).getByRole('button', { name: /^Sign out session / }), 2);
	await page.getByRole('tab', { name: 'Administration' }).click();
	await expectUniqueNames(page.getByRole('tabpanel', { name: 'Administration' }).getByRole('button', { name: /^(Disable|Enable) / }), 0);
});

test('a 401 without a JSON code (a proxy page) still goes to login', async ({ page }) => {
	const res = await page.request.post('/api/auth/login', { data: { email: ADMIN, password: PW }, headers: { origin: test.info().project.use.baseURL! } });
	expect(res.ok()).toBe(true);
	await page.route('**/api/me', (route) => route.fulfill({ status: 401, contentType: 'text/html', body: '<h1>401</h1>' }));
	await page.goto('/settings');
	await expect(page).toHaveURL(/\/login$/);
});

test('admin resets a user password: link works once, old session ends', async ({ page, browser }, info) => {
	const { ctx, p2, email } = await invitedUser(page, browser, info);
	await page.getByRole('button', { name: `Reset password of ${email}` }).click();
	// Not offered on the admin's own row.
	await expect(page.getByRole('button', { name: `Reset password of ${ADMIN}` })).toHaveCount(0);
	const link = (await page.getByTestId('reset-link').innerText()).replace(/^https?:\/\/[^/]+/, '');

	const ctx3 = await browser.newContext({ viewport: page.viewportSize()!, locale: 'en-US' });
	const p3 = await ctx3.newPage();
	await p3.goto(link);
	await p3.getByLabel('New password').fill('password1234');
	await p3.getByRole('button', { name: 'Set password' }).click();
	await expect(p3.getByRole('alert')).toBeVisible(HASH_WAIT);
	await p3.getByLabel('New password').fill('copper walrus meadow eighty');
	await p3.getByRole('button', { name: 'Set password' }).click();
	await expect(p3.getByRole('status')).toHaveText('Your password was changed. You can sign in now.', HASH_WAIT);
	await p3.getByRole('link', { name: 'Go to sign in' }).click();
	await expect(p3).toHaveURL(/\/login$/);

	// Old session is gone; the link is spent; the new password signs in.
	await p2.goto('/settings');
	await expect(p2).toHaveURL(/\/login$/);
	await p3.goto(link);
	await p3.getByLabel('New password').fill('another walrus meadow eighty');
	await p3.getByRole('button', { name: 'Set password' }).click();
	await expect(p3.getByRole('alert')).toContainText('invalid, already used or expired', HASH_WAIT);
	await signIn(p3, email, 'copper walrus meadow eighty');
	await ctx.close();
	await ctx3.close();
});

/** Ends the session only: unlike clearing cookies it keeps the trusted-device cookie, as a real sign-out does. */
async function signOut(page: Page) {
	const res = await page.request.post('/api/auth/logout', { headers: { origin: new URL(page.url()).origin } });
	expect(res.ok()).toBe(true);
}

test('a trusted device skips the code at sign-in until it is removed in Settings', async ({ page, browser }, info) => {
	const { ctx, p2, email } = await invitedUser(page, browser, info);
	await p2.goto('/settings?tab=security');
	await p2.getByRole('button', { name: 'Set up' }).click();
	const secret = await p2.getByTestId('totp-secret').innerText();
	await p2.getByLabel('Code', { exact: true }).fill(totp(secret));
	await p2.getByLabel('Confirm with your password').fill(NEW_PW);
	await p2.getByRole('button', { name: 'Enable' }).click();
	await expect(p2.getByText('Enabled.')).toBeVisible(HASH_WAIT);
	await expect(p2.getByText('No trusted devices.')).toBeVisible();
	await signOut(p2);

	const login = async () => {
		await p2.goto('/login');
		await p2.getByLabel('Email').fill(email);
		await p2.getByLabel('Password').fill(NEW_PW);
		await p2.getByRole('button', { name: 'Sign in' }).click();
	};
	await login();
	const trust = p2.getByLabel("Don't ask for the code on this device for 30 days");
	await expect(trust).not.toBeChecked();
	await p2.getByLabel('Authentication code').fill(totp(secret, Date.now() + 30_000));
	await trust.check();
	await p2.getByRole('button', { name: 'Sign in' }).click();
	await expect(p2.getByTestId('headline')).toBeVisible(HASH_WAIT);
	await signOut(p2);

	// Password only: the cookie answers the second factor.
	await login();
	await expect(p2.getByTestId('headline')).toBeVisible(HASH_WAIT);
	await p2.goto('/settings?tab=security');
	const panel = p2.getByRole('tabpanel', { name: 'Security' });
	await expect(panel.getByText('This device')).toBeVisible(HASH_WAIT);
	await panel.getByRole('button', { name: /^Remove device 1/ }).click();
	await expect(p2.getByText('No trusted devices.')).toBeVisible(HASH_WAIT);
	await signOut(p2);

	await login();
	await expect(p2.getByLabel('Authentication code')).toBeVisible(HASH_WAIT);
	await ctx.close();
});

test('"Remember my username" pre-fills the email after sign-out until "Not you?"', async ({ page }) => {
	await page.goto('/login');
	await page.getByLabel('Email').fill(ADMIN);
	await page.getByLabel('Password').fill(PW);
	await page.getByLabel('Remember my username').check();
	await page.getByRole('button', { name: 'Sign in' }).click();
	await expect(page.getByTestId('headline')).toBeVisible(HASH_WAIT);
	await signOut(page);

	await page.goto('/login');
	await expect(page.getByLabel('Email')).toHaveValue(ADMIN);
	await expect(page.getByText('Remembered on this device')).toBeVisible();
	await expect(page.getByLabel('Remember my username')).toBeChecked();
	await page.getByRole('button', { name: 'Not you?' }).click();
	await expect(page.getByLabel('Email')).toHaveValue('');
	await expect(page.getByText('Remembered on this device')).toHaveCount(0);
	await page.reload();
	await expect(page.getByLabel('Email')).toHaveValue('');
	await expect(page.getByLabel('Remember my username')).not.toBeChecked();
});
