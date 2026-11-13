import { expect, test, type Page } from '@playwright/test';
import { makeUser, uniq } from './helpers';

// The mailbox is the fake one (cargo feature `e2e-fake-mail`, fixtures from bank_mail/tests/fixtures): it
// accepts only this app password (spaces are dropped on save) and holds 4 bank mails.
const APP_PASSWORD = 'e2e fake app password';
const origin = (page: Page) => ({ origin: new URL(test.info().project.use.baseURL!).origin });
const post = async (page: Page, path: string, data: object, method: 'post' | 'put' = 'post') => {
	const res = await page.request[method](`/api${path}`, { data, headers: origin(page) });
	expect(res.ok(), await res.text()).toBe(true);
	return res.json();
};

async function toMailbox(page: Page, tag: string) {
	await makeUser(page, uniq(`e2e-bank-${tag}-${test.info().project.name}@example.test`));
	await post(page, '/accounts', { name: 'Visa colones', type: 'card', currency: 'CRC', initial_balance: '0' });
	await post(page, '/accounts', { name: 'Visa dolares', type: 'card', currency: 'USD', initial_balance: '0' });
	await page.goto('/settings?tab=bank-import');
	const next = page.getByRole('button', { name: 'Continue' });
	await expect(next).toBeDisabled();
	await page.getByRole('checkbox', { name: /I understand/ }).check();
	await next.click();
	await page.getByLabel('Email address').fill('titular.prueba@example.com');
}

async function connect(page: Page) {
	await page.getByRole('textbox', { name: 'App password' }).fill(APP_PASSWORD);
	await page.getByRole('button', { name: 'Test connection' }).click();
	await expect(page.getByRole('status')).toContainText('4 bank emails found');
}

test('onboarding_to_active_then_status', async ({ page }) => {
	await toMailbox(page, 'full');
	// Wrong password: the translated error, and Continue stays blocked.
	await page.getByRole('textbox', { name: 'App password' }).fill('wrong password');
	await page.getByRole('button', { name: 'Test connection' }).click();
	await expect(page.getByRole('alert')).toContainText('Gmail rejected the address or the app password');
	await expect(page.getByRole('button', { name: 'Continue' })).toBeDisabled();
	// Right one: found count.
	await page.getByRole('textbox', { name: 'App password' }).fill(APP_PASSWORD);
	await page.getByRole('button', { name: 'Test connection' }).click();
	await expect(page.getByRole('status')).toContainText('4 bank emails found');
	await page.getByRole('button', { name: 'Continue' }).click();

	// Banks: three supported with counts, one unsupported with its "Add support" button.
	await expect(page.getByRole('heading', { name: 'Banks found' })).toBeVisible();
	for (const bank of ['BAC', 'Promerica', 'DAVIbank/Scotiabank CR']) await expect(page.getByText(bank, { exact: true })).toBeVisible();
	await expect(page.getByText('Banco Nacional')).toBeVisible();
	await expect(page.getByText('Not supported yet')).toBeVisible();
	await expect(page.getByRole('button', { name: 'Add support for this bank' })).toBeEnabled();

	// Back to the mailbox: the password shows as saved, never its value.
	await page.getByRole('button', { name: 'Back' }).click();
	await expect(page.getByTestId('bank-pw-saved')).toContainText(/Saved · updated \d\d\/\d\d\/\d\d/);
	await expect(page.getByRole('textbox', { name: 'App password' })).toHaveValue('');
	await page.getByRole('button', { name: 'Continue' }).click();
	await page.getByRole('button', { name: 'Continue' }).click();

	// Accounts: one row per (bank, card, digits, currency); assign two, create one, leave one.
	await expect(page.getByRole('heading', { name: 'Assign each card or account' })).toBeVisible();
	await expect(page.getByRole('listitem').filter({ hasText: '····' })).toHaveCount(4);
	await page.getByLabel(/^Account for BAC Card ····1111 · CRC/).selectOption({ label: 'Visa colones · CRC' });
	await page.getByLabel(/^Account for BAC Card ····1111 · USD/).selectOption({ label: 'Visa dolares · USD' });
	await page.getByLabel(/^Account for Promerica/).selectOption({ label: 'Create new account' });
	await expect(page.getByText('"Promerica ····2222 CRC" is created')).toBeVisible();
	await page.getByRole('button', { name: 'See preview' }).click();

	// Dry run: nothing written, items listed, counts per outcome.
	await expect(page.getByRole('heading', { name: 'Preview of the last 4 weeks' })).toBeVisible();
	await expect(page.getByTestId('bank-dry-counts')).toContainText('3Would be created');
	await expect(page.getByTestId('bank-dry-counts')).toContainText('1Unassigned account');
	const items = page.getByRole('list', { name: 'Preview of the last 4 weeks' }).getByRole('listitem');
	await expect(items).toHaveCount(4);
	await expect(items.filter({ hasText: 'COMERCIO PRUEBA 1' })).toContainText('Would be created');
	await expect(items.filter({ hasText: 'Waiting in Review' })).toHaveCount(1);
	expect((await (await page.request.get('/api/bank-import/source')).json()).counts.imported).toBe(0);

	// default = today (the fixture mails are older), so the cutoff is moved back to book them
	await expect(page.getByLabel('Import movements from')).toHaveValue((await (await page.request.get('/api/bank-import/source')).json()).today);
	await page.getByLabel('Import movements from').fill('2000-01-01');
	await page.getByRole('button', { name: 'Activate reading' }).click();
	await expect(page.getByTestId('bank-state')).toHaveText('Reading active');
	await expect(page.getByTestId('bank-book-from')).toHaveText('Importing movements from 01/01/00');
	await expect(page.getByText('titular.prueba@example.com · Gmail')).toBeVisible();
	await expect(page.getByText('3', { exact: true }).first()).toBeVisible();
	await expect(page.getByText('imported', { exact: true })).toBeVisible();

	// The assignment really went through: the created account exists.
	const accounts = (await (await page.request.get('/api/accounts')).json()) as { name: string }[];
	expect(accounts.map((a) => a.name)).toContain('Promerica ····2222 CRC');

	// Pause and resume.
	await page.getByRole('button', { name: 'Pause' }).click();
	await expect(page.getByTestId('bank-state')).toHaveText('Reading paused');
	await page.getByRole('button', { name: 'Resume' }).click();
	await expect(page.getByTestId('bank-state')).toHaveText('Reading active');

	// Disconnect: confirm dialog, then the password state is cleared and entries stay.
	await page.getByRole('button', { name: 'Disconnect' }).click();
	const dialog = page.getByRole('dialog', { name: 'Disconnect the mailbox?' });
	await expect(dialog).toContainText('The stored password is deleted');
	await dialog.getByRole('button', { name: 'Cancel' }).click();
	await expect(page.getByTestId('bank-state')).toBeVisible();
	await page.getByRole('button', { name: 'Disconnect' }).click();
	await dialog.getByRole('button', { name: 'Delete password and disconnect' }).click();
	await expect(page.getByRole('heading', { name: 'Import your movements from bank emails' })).toBeVisible();
	const src = await (await page.request.get('/api/bank-import/source')).json();
	expect(src.state).toBe('disconnected');
	expect(src.app_password).toEqual({ set: false, updated_at: null });
	await page.getByRole('checkbox', { name: /I understand/ }).check();
	await page.getByRole('button', { name: 'Continue' }).click();
	await expect(page.getByTestId('bank-pw-saved')).toHaveCount(0);
});

test('rules_edit_and_delete', async ({ page }) => {
	await toMailbox(page, 'rules');
	await connect(page);
	await page.getByRole('button', { name: 'Continue' }).click();
	await expect(page.getByRole('heading', { name: 'Banks found' })).toBeVisible();
	await page.getByRole('button', { name: 'Continue' }).click();
	await page.getByRole('button', { name: 'See preview' }).click();
	await page.getByLabel('Import movements from').fill('2000-01-01');
	await page.getByRole('button', { name: 'Activate reading' }).click();
	await expect(page.getByTestId('bank-state')).toHaveText('Reading active');
	await expect(page.getByText('No rules yet.')).toBeVisible();

	const cats = (await (await page.request.get('/api/categories')).json()) as { id: string; name: string; archived: boolean }[];
	const [a, b] = cats.filter((c) => !c.archived);
	await post(page, '/bank-import/rules', { merchant: 'SUPER EJEMPLO', category_id: a.id }, 'put');
	await post(page, '/bank-import/rules', { merchant: 'TAXI *TRIP', category_id: a.id }, 'put');
	await page.reload();
	const row = page.getByRole('listitem').filter({ hasText: 'super ejemplo' });
	await expect(row).toContainText(a.name);
	await row.getByRole('button', { name: 'Edit rule super ejemplo' }).click();
	const dialog = page.getByRole('dialog', { name: 'Edit rule' });
	await dialog.getByLabel('Category').selectOption(b.id);
	await dialog.getByRole('button', { name: 'Save' }).click();
	await expect(row).toContainText(b.name);
	await page.getByRole('button', { name: 'Delete rule taxi *trip' }).click();
	await expect(page.getByRole('listitem').filter({ hasText: 'taxi *trip' })).toHaveCount(0);
	await expect(row).toBeVisible();
});

test('change_password_and_a11y_names', async ({ page }) => {
	await toMailbox(page, 'pw');
	await connect(page);
	await page.getByRole('button', { name: 'Continue' }).click();
	await page.getByRole('button', { name: 'Continue' }).click();
	await page.getByRole('button', { name: 'See preview' }).click();
	await page.getByLabel('Import movements from').fill('2000-01-01');
	await page.getByRole('button', { name: 'Activate reading' }).click();
	await page.getByRole('button', { name: 'Change password' }).click();
	const dialog = page.getByRole('dialog', { name: 'New app password' });
	await dialog.getByLabel('App password').fill('nope');
	await dialog.getByRole('button', { name: 'Save' }).click();
	await expect(dialog).toBeHidden();
	await expect(page.getByRole('heading', { name: 'Reading active' })).toBeVisible();
	// No layout overflow at this viewport.
	expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
});

test('retry_after_failure_creates_the_account_once', async ({ page }) => {
	await toMailbox(page, 'retry');
	await connect(page);
	await page.getByRole('button', { name: 'Continue' }).click();
	await page.getByRole('button', { name: 'Continue' }).click();
	await page.getByLabel(/^Account for Promerica/).selectOption({ label: 'Create new account' });
	// The first map write fails after the account was created; the retry must reuse it.
	let failed = false;
	await page.route('**/api/bank-import/account-map', (route) => (failed ? route.continue() : ((failed = true), route.fulfill({ status: 500, json: { code: 'internal', message: 'x' } }))));
	await page.getByRole('button', { name: 'See preview' }).click();
	await expect(page.getByRole('alert')).toBeVisible();
	await page.getByRole('button', { name: 'See preview' }).click();
	await expect(page.getByTestId('bank-dry-counts')).toBeVisible();
	const accounts = (await (await page.request.get('/api/accounts')).json()) as { name: string }[];
	expect(accounts.filter((a) => a.name === 'Promerica ····2222 CRC')).toHaveLength(1);
});
