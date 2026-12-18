import { expect, test, type Page } from '@playwright/test';
import { signIn, sql, uniq } from './helpers';

const NEW_PW = 'violet tractor lagoon sixty';

/** An invitation made through the API, so each test owns its row (the list is shared by every project). */
async function makeInvite(page: Page) {
	const origin = new URL(page.url()).origin;
	const r = await page.request.post('/api/admin/invites', { headers: { origin } });
	expect(r.ok(), await r.text()).toBe(true);
	return (await r.json()) as { id: string; token: string };
}
const accept = (page: Page, token: string, email = uniq('e2e-inv@example.test')) =>
	page.request.post('/api/auth/accept-invite', { data: { token, email, password: NEW_PW }, headers: { origin: new URL(page.url()).origin } });

const LOAD = { timeout: 15_000 };
/** The row of an invitation made by this test; the list is long and shared, so find it by id and reload once if the first load was slow. */
async function openRow(page: Page, id: string) {
	const row = page.locator(`li[data-invite="${id}"]`);
	for (let attempt = 0; attempt < 2; attempt++) {
		await page.goto('/settings');
		await page.getByRole('tab', { name: 'Administration' }).click();
		if (await row.isVisible({ timeout: 0 }).catch(() => false)) break;
		try {
			await row.waitFor({ state: 'visible', timeout: attempt ? 15_000 : 8_000 });
			break;
		} catch (e) {
			if (attempt) throw e;
		}
	}
	await expect(row).toBeVisible(LOAD);
	return row;
}
const tokenOf = (link: string) => link.split('#')[1];

test('renew shows the new link once, copies it and kills the old one', async ({ page, context }) => {
	await context.grantPermissions(['clipboard-read', 'clipboard-write']);
	await signIn(page);
	const { id, token } = await makeInvite(page);
	const row = await openRow(page, id);
	await expect(row.getByRole('button', { name: /^Copy the link/ })).toHaveCount(0);
	const renewed = page.waitForResponse((r) => r.url().includes(`/admin/invites/${id}/renew`));
	await row.getByRole('button', { name: /^Renew the invitation of \d\d\/\d\d\/\d\d \d\d:\d\d$/ }).click();
	expect((await renewed).ok()).toBe(true);
	const link = row.getByTestId('invite-link');
	await expect(link).toBeVisible(LOAD);
	await expect(row.getByText('The previous link stopped working')).toBeVisible();
	const fresh = tokenOf(await link.innerText());
	expect(fresh).not.toBe(token);
	await row.getByRole('button', { name: /^Copy the link/ }).click();
	await expect(row.getByRole('status')).toHaveText('Link copied to the clipboard.', { timeout: 15_000 });
	expect(await page.evaluate(() => navigator.clipboard.readText())).toContain(fresh);
	expect((await accept(page, token)).status()).toBe(400);
	// The list never brings the link back.
	await page.reload();
	await page.getByRole('tab', { name: 'Administration' }).click();
	await expect(page.locator(`li[data-invite="${id}"]`)).toBeVisible();
	await expect(page.getByTestId('invite-link')).toHaveCount(0);
	expect((await accept(page, fresh)).status()).toBe(200);
});

test('revoke asks first, starts on Cancel and removes the row', async ({ page }) => {
	await signIn(page);
	const { id, token } = await makeInvite(page);
	const row = await openRow(page, id);
	const revoke = row.getByRole('button', { name: /^Revoke the invitation of/ });
	await revoke.click();
	const dialog = page.getByRole('dialog');
	await expect(dialog.getByRole('button', { name: 'Cancel' })).toBeFocused();
	await dialog.getByRole('button', { name: 'Cancel' }).click();
	await expect(row).toBeVisible();
	await revoke.click();
	await dialog.getByRole('button', { name: 'Revoke invitation' }).click();
	await expect(row).toHaveCount(0);
	expect((await accept(page, token)).status()).toBe(400);
});

test('a used invitation has no actions and an expired one can be renewed', async ({ page }) => {
	await signIn(page);
	const used = await makeInvite(page);
	expect((await accept(page, used.token)).status()).toBe(200);
	await signIn(page);
	const old = await makeInvite(page);
	sql(`UPDATE invite SET expires_at = now() - interval '1 second' WHERE id = '${old.id}'`);
	const usedRow = await openRow(page, used.id);
	await expect(usedRow.getByText('Used', { exact: true })).toBeVisible(LOAD);
	await expect(usedRow.getByRole('button')).toHaveCount(0);
	const row = page.locator(`li[data-invite="${old.id}"]`);
	await expect(row.getByText('Expired', { exact: true }).first()).toBeVisible(LOAD);
	const renewed = page.waitForResponse((r) => r.url().includes(`/admin/invites/${old.id}/renew`));
	await row.getByRole('button', { name: /^Renew the invitation of/ }).click();
	expect((await renewed).ok()).toBe(true);
	await expect(row.getByTestId('invite-link')).toBeVisible(LOAD);
	await expect(row.getByText('Open', { exact: true })).toBeVisible(LOAD);
	expect((await accept(page, old.token)).status()).toBe(400);
	await expect(page.getByRole('tabpanel').locator('[aria-label="Invitations"]')).toBeVisible();
});

test('renewing an invitation accepted meanwhile says it is gone, not a connection error', async ({ page }) => {
	await signIn(page);
	const { id } = await makeInvite(page);
	const row = await openRow(page, id);
	sql(`UPDATE invite SET used_at = now() WHERE id = '${id}'`);
	await row.getByRole('button', { name: /^Renew the invitation of/ }).click();
	await expect(page.getByRole('status').filter({ hasText: 'no longer available' })).toBeVisible(LOAD);
	await expect(row.getByRole('button')).toHaveCount(0, LOAD);
});

test('revoking an invitation already deleted says it is gone and drops the row', async ({ page }) => {
	await signIn(page);
	const { id } = await makeInvite(page);
	const row = await openRow(page, id);
	const del = await page.request.delete(`/api/admin/invites/${id}`, { headers: { origin: new URL(page.url()).origin } });
	expect(del.ok()).toBe(true);
	await row.getByRole('button', { name: /^Revoke the invitation of/ }).click();
	await page.getByRole('dialog').getByRole('button', { name: 'Revoke invitation' }).click();
	await expect(page.getByRole('status').filter({ hasText: 'no longer available' })).toBeVisible(LOAD);
	await expect(page.getByRole('dialog')).toHaveCount(0);
	await expect(row).toHaveCount(0, LOAD);
});
