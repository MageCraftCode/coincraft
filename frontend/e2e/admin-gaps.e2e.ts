import { expect, test, type Page } from '@playwright/test';
import { ADMIN, PW, HASH_WAIT, makeUser, signIn, totp, uniq } from './helpers';

const origin = () => new URL(test.info().project.use.baseURL!).origin;
const shot = async (page: Page, name: string) => {
	if (process.env.GAPS_SHOTS) await page.screenshot({ path: `${process.env.GAPS_SHOTS}/${name}-${test.info().project.name}.png`, fullPage: true });
};

/** Turns 2FA on for the signed-in user through the Seguridad tab; returns the secret. */
async function enable2fa(page: Page) {
	await page.goto('/settings?tab=security');
	await page.getByRole('button', { name: 'Set up' }).click();
	const secret = await page.getByTestId('totp-secret').innerText();
	await page.getByLabel('Code', { exact: true }).fill(totp(secret));
	await page.getByLabel('Confirm with your password').fill(PW);
	await page.getByRole('button', { name: 'Enable' }).click();
	await expect(page.getByText('Enabled.')).toBeVisible(HASH_WAIT);
	return secret.replaceAll(' ', '');
}

test('regenerate recovery codes: confirm, show once, gate the close, old set gone', async ({ page }) => {
	await makeUser(page, uniq(`e2e-rc-${test.info().project.name}@example.test`));
	const secret = await enable2fa(page);
	await page.reload();
	await expect(page.getByText('10 of 10 recovery codes left unused.')).toBeVisible();
	await page.getByRole('button', { name: 'Generate new recovery codes' }).click();
	const dlg = page.getByRole('dialog', { name: 'Generate new recovery codes' });
	await shot(page, 'f-regen');
	await dlg.getByLabel('Password', { exact: true }).fill('wrong wrong wrong');
	await dlg.getByLabel('Current code from your authenticator app').fill(totp(secret, Date.now() + 30_000));
	await dlg.getByRole('button', { name: 'Generate codes' }).click();
	await expect(dlg.getByRole('alert')).toHaveText('Wrong email, password or code.', HASH_WAIT);
	await dlg.getByLabel('Password', { exact: true }).fill(PW);
	await dlg.getByLabel('Current code from your authenticator app').fill(totp(secret, Date.now() + 30_000));
	await dlg.getByRole('button', { name: 'Generate codes' }).click();
	const shown = page.getByRole('dialog', { name: 'Your new recovery codes' });
	await expect(shown.getByTestId('new-codes').getByRole('listitem')).toHaveCount(10, HASH_WAIT);
	await shot(page, 'f-codes');
	const done = shown.getByRole('button', { name: 'Done' });
	await expect(done).toBeDisabled();
	await page.keyboard.press('Escape');
	await expect(shown).toBeVisible();
	await shown.getByLabel('I saved them').check();
	await done.click();
	await expect(shown).toBeHidden();
	await expect(page.getByText('10 of 10 recovery codes left unused.')).toBeVisible();
});

test('activity log: admin sees their sign-in and can filter; a user has no access', async ({ page, browser }) => {
	await signIn(page);
	await page.goto('/settings?tab=admin&sub=log');
	const panel = page.getByRole('tabpanel', { name: 'Activity log' });
	await expect(panel.getByRole('heading', { name: 'Activity log' })).toBeVisible();
	await expect(panel.getByText('Sign-in', { exact: true }).filter({ visible: true }).first()).toBeVisible();
	await shot(page, 'e-log');
	await panel.getByLabel('Event type').selectOption('sign_out');
	await panel.getByLabel('From', { exact: true }).fill('2001-01-01');
	await panel.getByLabel('To', { exact: true }).fill('2001-01-02');
	await expect(panel.getByText('No events match these filters.')).toBeVisible();
	const other = await browser.newContext();
	const p2 = await other.newPage();
	await makeUser(p2, uniq(`e2e-nolog-${test.info().project.name}@example.test`));
	expect((await p2.request.get('/api/admin/audit')).status()).toBe(403);
	expect(ADMIN).toContain('@');
	await other.close();
});

test('activity log: a slow older response never overwrites the latest filter', async ({ page }) => {
	await signIn(page);
	await page.goto('/settings?tab=admin&sub=log');
	const panel = page.getByRole('tabpanel', { name: 'Activity log' });
	await expect(panel.getByText('Sign-in', { exact: true }).filter({ visible: true }).first()).toBeVisible();
	// The request without `to` (the From-only filter) answers late, after the final one, and its answer must have rows:
	// otherwise a stale write would be invisible next to the empty final one.
	let earlyTotal = 0;
	await page.route('**/api/admin/audit?*', async (route) => {
		if (new URL(route.request().url()).searchParams.has('to')) return route.continue();
		const res = await route.fetch();
		earlyTotal = ((await res.json()) as { total: number }).total;
		await new Promise((r) => setTimeout(r, 1500));
		return route.fulfill({ response: res });
	});
	await panel.getByLabel('From', { exact: true }).fill('2001-01-01');
	await panel.getByLabel('To', { exact: true }).fill('2001-01-02');
	await expect(panel.getByText('No events match these filters.')).toBeVisible();
	await page.waitForTimeout(2500);
	expect(earlyTotal).toBeGreaterThan(0);
	await expect(panel.getByText('No events match these filters.')).toBeVisible();
});

const api = async (page: Page, method: 'post' | 'get', path: string, data?: object) => {
	const res = await page.request[method](path, { data, headers: { origin: origin() } });
	expect(res.ok(), await res.text()).toBe(true);
	return res.json();
};

test('admin transfers an account to another user, then deletes the old owner', async ({ page }) => {
	const tag = test.info().project.name;
	const [from, to] = [uniq(`e2e-from-${tag}@example.test`), uniq(`e2e-to-${tag}@example.test`)];
	await makeUser(page, from);
	const acc = (await api(page, 'post', '/api/accounts', { name: 'E2E Casa', currency: 'CRC', type: 'bank', initial_balance: '1000' })) as { id: string };
	await api(page, 'post', '/api/entries', { kind: 'expense', amount: '10', account_id: acc.id, occurred_at: new Date().toISOString().slice(0, 16), description: 'E2E cafe', idempotency_key: crypto.randomUUID() });
	await makeUser(page, to);
	await signIn(page);
	await page.goto('/settings?tab=admin');
	const panel = page.getByRole('tabpanel', { name: 'Administration' });
	await expect(panel.getByRole('button', { name: `Transfer accounts of ${from}` })).toBeVisible();
	await shot(page, 'a-users');
	// transfer
	await panel.getByRole('button', { name: `Transfer accounts of ${from}` }).click();
	const tr = page.getByRole('dialog', { name: /^Transfer accounts of/ });
	await expect(tr.getByText('E2E Casa')).toBeVisible();
	await shot(page, 'c-transfer');
	await tr.getByLabel('New owner').selectOption({ label: `${to.split('@')[0]} · ${to}` });
	const go = tr.getByRole('button', { name: 'Transfer 1 account' });
	await expect(go).toBeDisabled();
	await tr.getByLabel('Your administrator password').fill('wrong wrong wrong');
	await go.click();
	await expect(tr.getByRole('alert')).toHaveText('Wrong email, password or code.', HASH_WAIT);
	await tr.getByLabel('Your administrator password').fill(PW);
	await go.click();
	await expect(panel.getByRole('status')).toContainText('1 account transferred', HASH_WAIT);
	const users = (await api(page, 'get', '/api/admin/users')) as { id: string; email: string }[];
	const id = (e: string) => users.find((u) => u.email === e)!.id;
	expect(((await api(page, 'get', `/api/admin/users/${id(to)}/purge-preview`)) as { accounts: number }).accounts).toBe(1);
	expect(((await api(page, 'get', `/api/admin/users/${id(from)}/purge-preview`)) as { accounts: number }).accounts).toBe(0);
	// delete the old owner
	await panel.getByRole('button', { name: `Delete ${from}` }).click();
	const del = page.getByRole('dialog', { name: /^Delete / });
	await expect(del.getByLabel('Your administrator password')).toBeVisible();
	await shot(page, 'b-delete');
	const red = del.getByRole('button', { name: 'Delete user' });
	await expect(red).toBeDisabled();
	await del.getByLabel('Your administrator password').fill(PW);
	await del.getByLabel(/Type DELETE/).fill('DELETE');
	await expect(red).toBeEnabled();
	await red.click();
	await expect(panel.getByText(from)).toHaveCount(0, HASH_WAIT);
	await expect(panel.getByText(to).filter({ visible: true }).first()).toBeVisible();
});
