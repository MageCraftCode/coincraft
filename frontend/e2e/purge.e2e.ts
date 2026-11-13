import { expect, test, type Page } from '@playwright/test';
import { ADMIN, PW, HASH_WAIT, crAt, makeUser, signIn, totp, uniq } from './helpers';

const post = async (page: Page, path: string, data: object) => {
	const res = await page.request.post(path, { data, headers: { origin: new URL(test.info().project.use.baseURL!).origin } });
	expect(res.ok(), await res.text()).toBe(true);
	return res.json();
};
const get = async (page: Page, path: string) => (await page.request.get(path)).json();
const shot = async (page: Page, name: string) => {
	if (process.env.PURGE_SHOTS) await page.screenshot({ path: `${process.env.PURGE_SHOTS}/${name}-${test.info().project.name}.png` });
};

/** Two accounts with two entries each (one transfer pair), owned by the freshly made user. */
async function seed(page: Page, tag: string) {
	await makeUser(page, uniq(`e2e-purge-${tag}-${test.info().project.name}@example.test`));
	const mk = (name: string) => post(page, '/api/accounts', { name, currency: 'CRC', type: 'bank', initial_balance: '1000' }) as Promise<{ id: string }>;
	const [one, two] = [await mk('E2E Tarjeta'), await mk('E2E Ahorro')];
	for (const [acc, d] of [[one, 'uno'], [one, 'dos'], [two, 'tres'], [two, 'cuatro']] as const) {
		await post(page, '/api/entries', { kind: 'expense', amount: '10', account_id: acc.id, occurred_at: crAt('00:10'), description: `E2E ${d}`, idempotency_key: crypto.randomUUID() });
	}
	return { one, two };
}
const counts = (page: Page) => get(page, '/api/me/purge') as Promise<{ movements: number; accounts: number }>;

async function enable2fa(page: Page) {
	await page.goto('/settings?tab=security');
	await page.getByRole('button', { name: 'Set up' }).click();
	const secret = await page.getByTestId('totp-secret').innerText();
	await page.getByLabel('Code', { exact: true }).fill(totp(secret));
	await page.getByLabel('Confirm with your password').fill(PW);
	await page.getByRole('button', { name: 'Enable' }).click();
	await expect(page.getByText('Enabled.')).toBeVisible(HASH_WAIT);
	return secret;
}

test('purge_all_movements', async ({ page }) => {
	await seed(page, 'all');
	expect((await counts(page)).movements).toBe(4);
	await page.goto('/settings?tab=profile');
	await expect(page.getByRole('heading', { name: 'Danger zone' })).toBeVisible();
	await page.getByRole('heading', { name: 'Danger zone' }).scrollIntoViewIfNeeded();
	await shot(page, 'a-zone');
	await page.getByRole('button', { name: 'Delete movements' }).click();
	const dialog = page.getByRole('dialog', { name: 'Delete all my movements' });
	await expect(dialog).toContainText('4 movements in 2 accounts');
	const red = dialog.getByRole('button', { name: 'Delete movements' });
	await expect(red).toBeDisabled();
	await dialog.getByLabel('Password', { exact: true }).fill('wrong wrong wrong');
	await dialog.getByLabel(/Type DELETE/).fill('DELETE');
	await shot(page, 'b-mov');
	await expect(red).toBeEnabled();
	await red.click();
	await expect(dialog.getByRole('alert')).toHaveText('Wrong email, password or code.', HASH_WAIT);
	await expect(dialog.getByLabel('Password', { exact: true })).toHaveValue('');
	// the pre-purge export downloads a file
	const [download] = await Promise.all([page.waitForEvent('download'), dialog.getByRole('button', { name: 'Download export first' }).click()]);
	expect(download.suggestedFilename()).toMatch(/\.(zip|csv)$/);
	await dialog.getByLabel('Password', { exact: true }).fill(PW);
	await red.click();
	await expect(dialog).toBeHidden(HASH_WAIT);
	await expect(page.getByRole('status')).toContainText('Movements deleted');
	await shot(page, 'f-toast');
	expect(await counts(page)).toMatchObject({ movements: 0, accounts: 2 });
});

test('purge_one_account_with_two_factor', async ({ page }) => {
	const { one } = await seed(page, 'one');
	const secret = await enable2fa(page);
	await page.goto(`/accounts/${one.id}`);
	await page.getByRole('button', { name: 'Delete movements' }).click();
	const dialog = page.getByRole('dialog', { name: /Delete movements of/ });
	await expect(dialog).toContainText('2 movements of this account');
	const red = dialog.getByRole('button', { name: 'Delete movements' });
	await dialog.getByLabel('Password', { exact: true }).fill(PW);
	await dialog.getByLabel('Two-step verification code').fill('000000');
	await dialog.getByLabel(/Type the account name/).fill('E2E Tarjeta');
	await shot(page, 'e-account-dialog');
	await red.click();
	await expect(dialog.getByRole('alert')).toHaveText('The verification code is not valid.', HASH_WAIT);
	await dialog.getByLabel('Password', { exact: true }).fill(PW);
	// the code used to enable 2FA is spent; the next 30 s window is accepted
	await dialog.getByLabel('Two-step verification code').fill(totp(secret, Date.now() + 30_000));
	await red.click();
	await expect(dialog).toBeHidden(HASH_WAIT);
	await expect(page.getByRole('status').filter({ hasText: 'Movements deleted' })).toContainText('2 movements deleted');
	const after = (await counts(page)) as { movements: number; owned: { name: string; movements: number }[] };
	expect(after.movements).toBe(2);
	expect(after.owned.find((a) => a.name === 'E2E Tarjeta')?.movements).toBe(0);
});

test('purge_user_refused_for_the_last_admin', async ({ page }) => {
	await signIn(page, ADMIN, PW);
	await page.goto('/settings?tab=profile');
	await page.getByRole('button', { name: 'Delete my user' }).click();
	const dialog = page.getByRole('dialog', { name: 'Delete my user' });
	await expect(dialog.getByRole('alert')).toContainText('You are the only administrator');
	await dialog.getByLabel('Password', { exact: true }).fill(PW);
	await dialog.getByLabel(/Type DELETE/).fill('DELETE');
	await expect(dialog.getByRole('button', { name: 'Delete my user' })).toBeDisabled();
	await shot(page, 'd-last');
	const scrolls = await page.evaluate(() => [document.documentElement.scrollWidth, window.innerWidth]);
	expect(scrolls[0]).toBeLessThanOrEqual(scrolls[1]);
});
