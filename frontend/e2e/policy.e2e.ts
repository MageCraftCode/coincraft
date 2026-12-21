import { execFileSync } from 'node:child_process';
import { expect, test, type Page } from '@playwright/test';
import { PW, makeUser, signIn, totp, uniq } from './helpers';

// Every step that hashes a password (Argon2) gets headroom: a loaded box must not turn a slow confirm into a failure.
const HASH_WAIT = { timeout: 15_000 };

const shot = async (page: Page, name: string) => {
	if (process.env.GAPS_SHOTS) await page.screenshot({ path: `${process.env.GAPS_SHOTS}/${name}-${test.info().project.name.replace('policy-', '')}.png`, fullPage: true });
};

// The shared e2e admin must stay free of 2FA (every other spec signs in with the password alone), so the
// policy is driven by a second admin of its own, created like the first one in global-setup.
const createAdmin = (email: string) => execFileSync('cargo', ['run', '-q', '--bin', 'coincraft-cli', '--', 'create-admin', '--email', email], { cwd: '../backend', input: `${PW}\n`, stdio: ['pipe', 'inherit', 'inherit'] });

test('require 2FA: the admin switches it on, a signed-in user without 2FA is sent to the forced setup and gets in after it', async ({ page, browser }) => {
	test.setTimeout(120_000); // create-admin runs cargo and several steps hash passwords: the default 30 s is tight under load
	const tag = test.info().project.name;
	const boss = uniq(`e2e-boss-${tag}@example.test`);
	createAdmin(boss);
	// A regular user with an open session (no 2FA), made while the shared admin can still invite.
	const other = await browser.newContext({ viewport: test.info().project.use.viewport });
	const p2 = await other.newPage();
	const email = uniq(`e2e-forced-${tag}@example.test`);
	await makeUser(p2, email);
	await p2.goto('/');
	await expect(p2.getByTestId('headline')).toBeVisible(HASH_WAIT);

	await signIn(page, boss);
	await page.goto('/settings?tab=security');
	await page.getByRole('button', { name: 'Set up' }).click();
	const secret = (await page.getByTestId('totp-secret').innerText()).replaceAll(' ', '');
	await page.getByLabel('Code', { exact: true }).fill(totp(secret));
	await page.getByLabel('Confirm with your password').fill(PW);
	await page.getByRole('button', { name: 'Enable' }).click();
	await expect(page.getByText('Enabled.')).toBeVisible(HASH_WAIT);

	await page.goto('/settings?tab=admin&sub=policy');
	const panel = page.getByRole('tabpanel', { name: 'Administration' });
	const toggle = panel.getByRole('switch', { name: 'Require two-step verification' });
	await expect(toggle).toHaveAttribute('aria-checked', 'false');
	try {
		await expect(panel.getByText(email)).toBeVisible();
		await toggle.click();
		// the switch re-confirms the admin: a wrong password changes nothing
		const confirm = panel.getByRole('form', { name: 'Confirm' });
		await confirm.getByLabel('Your administrator password').fill('wrong wrong wrong');
		await confirm.getByLabel('Your two-step verification code').fill(totp(secret, Date.now() + 30_000));
		await confirm.getByRole('button', { name: 'Confirm' }).click();
		await expect(panel.getByRole('alert')).toHaveText('Wrong email, password or code.', HASH_WAIT);
		await expect(toggle).toHaveAttribute('aria-checked', 'false');
		await confirm.getByLabel('Your administrator password').fill(PW);
		await confirm.getByLabel('Your two-step verification code').fill(totp(secret, Date.now() + 30_000));
		await confirm.getByRole('button', { name: 'Confirm' }).click();
		await expect(toggle).toHaveAttribute('aria-checked', 'true', HASH_WAIT);
		await shot(page, 'd-policy');

		// the open session: data is refused, and the next page load lands on the setup screen with nothing else offered
		const refused = await p2.request.get('/api/accounts');
		expect(refused.status()).toBe(403);
		expect((await refused.json()).code).toBe('totp_required_by_policy');
		await p2.goto('/expenses');
		await expect(p2).toHaveURL(/\/setup-2fa$/);
		await expect(p2.getByRole('heading', { name: 'Turn on two-step verification' })).toBeVisible();
		await expect(p2.getByRole('navigation')).toHaveCount(0);
		await shot(p2, 'd-forced');
		await p2.goto('/budgets');
		await expect(p2).toHaveURL(/\/setup-2fa$/);

		const key = (await p2.getByTestId('totp-secret').innerText()).replaceAll(' ', '');
		await p2.getByLabel('6-digit code').fill('000000');
		await p2.getByLabel('Password', { exact: true }).fill(PW);
		await p2.getByRole('button', { name: 'Turn on and continue' }).click();
		await expect(p2.getByRole('alert')).toHaveText('That code is not valid. Check the time on your phone and try again.', HASH_WAIT);
		await p2.getByLabel('6-digit code').fill(totp(key, Date.now() + 30_000));
		await p2.getByLabel('Password', { exact: true }).fill(PW);
		await p2.getByRole('button', { name: 'Turn on and continue' }).click();
		const codes = p2.getByTestId('new-codes').getByRole('listitem');
		await expect(codes).toHaveCount(10, HASH_WAIT);
		const go = p2.getByRole('button', { name: 'Continue' });
		await expect(go).toBeDisabled();
		await p2.getByLabel('I saved them').check();
		await go.click();
		await expect(p2.getByTestId('headline')).toBeVisible(HASH_WAIT);
		expect((await p2.request.get('/api/accounts')).ok()).toBe(true);
		await panel.getByRole('tab', { name: 'Users' }).click();
		await expect(panel.getByText(email, { exact: true }).filter({ visible: true })).toBeVisible();
	} finally {
		// the switch is instance-wide: never leave it on for the next spec
		// (the switch itself needs a fresh authenticator code, so reset it where global-setup does)
		execFileSync('docker', ['compose', '-f', '../compose.dev.yml', 'exec', '-T', 'db', 'psql', '-v', 'ON_ERROR_STOP=1', '-U', 'coincraft', '-d', 'coincraft', '-c', 'UPDATE instance_setting SET require_2fa = false']);
		await other.close();
	}
});
