import { expect, test, type Locator, type Page, type TestInfo } from '@playwright/test';
import { ADMIN, PW, crToday, makeUser, uniq } from './helpers';

const origin = (info: TestInfo) => new URL(info.project.use.baseURL!).origin;
type Entry = { id: string; amount: string; original_amount: string | null; original_currency: string | null };

async function api(page: Page, info: TestInfo, method: 'post' | 'put', path: string, data: object) {
	const response = await page.request[method](path, { data, headers: { origin: origin(info) } });
	expect(response.ok(), await response.text()).toBe(true);
	return response.json();
}
const entries = async (page: Page, info: TestInfo, month = crToday().slice(0, 7)) =>
	(await (await page.request.get(`/api/entries?month=${month}`, { headers: { origin: origin(info) } })).json()) as Entry[];

/** A manual USD rate (buy 500, sell 510) for `day`, written as the admin; the test user signs back in. */
async function rateOn(page: Page, info: TestInfo, email: string, day: string) {
	await page.request.post('/api/auth/login', { data: { email: ADMIN, password: PW }, headers: { origin: origin(info) } });
	await api(page, info, 'put', `/api/admin/fx/rates/${day}`, { buy: '500', sell: '510' });
	await page.request.post('/api/auth/login', { data: { email, password: PW }, headers: { origin: origin(info) } });
}

async function setup(page: Page, info: TestInfo, suffix: string) {
	const { email } = await makeUser(page, uniq(`e2e-cur-${suffix}-${info.project.name}@example.test`));
	await api(page, info, 'post', '/api/accounts', { name: 'E2E USD', currency: 'USD', type: 'bank', initial_balance: '0' });
	await api(page, info, 'post', '/api/categories', { name: 'E2E Food', kind: 'expense' });
	return email;
}

async function openForm(page: Page) {
	await page.goto('/expenses');
	await page.getByRole('button', { name: 'New entry' }).click();
	const dialog = page.getByRole('dialog', { name: 'New expense' });
	await expect(dialog).toBeVisible();
	return dialog;
}
async function chooseCrc(dialog: Locator) {
	await dialog.getByRole('button', { name: 'Currency: USD. Change' }).click();
	await dialog.page().getByRole('radio', { name: /^CRC/ }).click();
}
const typed = (dialog: Locator) => dialog.getByLabel('Amount', { exact: true });
const account = (dialog: Locator) => dialog.getByLabel('Amount in USD');
const save = (dialog: Locator) => dialog.getByRole('button', { name: /^Save/ });

test('crc_expense_on_a_usd_account_is_calculated_saved_and_reopened', async ({ page }, info) => {
	const email = await setup(page, info, 'calc');
	await rateOn(page, info, email, crToday());
	const dialog = await openForm(page);
	await chooseCrc(dialog);
	await typed(dialog).fill('10000');
	// 10 000 colones at the lower of buy and sell (500): 20 dollars, and the rate says where it came from.
	await expect(account(dialog)).toHaveValue('20.00');
	await expect(dialog.getByTestId('entry-rate')).toContainText('₡500.00 per $1');
	await expect(dialog.getByTestId('entry-rate')).toContainText('(manual)');
	await dialog.getByRole('radio', { name: 'E2E Food' }).click();
	await dialog.getByLabel('Description').fill('E2E converted');
	await save(dialog).click();
	await expect(page.getByText('E2E converted')).toBeVisible();
	expect(await entries(page, info)).toMatchObject([{ amount: '-20.0000', original_amount: '10000.0000', original_currency: 'CRC' }]);
	const row = page.getByRole('button', { name: /E2E converted/ });
	await expect(row.getByTestId('entry-charged')).toContainText('₡10,000.00');
	// Opening shows the account amount and the original; choosing the same currency again brings both back, never recalculated.
	await row.click();
	const edit = page.getByRole('dialog', { name: 'Edit entry' });
	await expect(typed(edit)).toHaveValue('20.00');
	await expect(edit.getByTestId('entry-original')).toHaveText('₡10,000.00');
	await chooseCrc(edit);
	await expect(typed(edit)).toHaveValue('10000.00');
	await expect(account(edit)).toHaveValue('20.00');
	await expect(edit.getByTestId('entry-rate')).toContainText('Saved effective rate ₡500.00 per $1');
	await expect(edit.getByText('Saved', { exact: true })).toBeVisible();
	// A new date keeps the saved amount and says how to recalculate.
	await edit.getByLabel('Date', { exact: true }).fill('2020-01-01');
	await expect(account(edit)).toHaveValue('20.00');
	await expect(edit.getByText('Saved amount kept; tap Recalculate to use the rate of 01/01/20.')).toBeVisible();
});

test('a_corrected_amount_is_kept_and_the_typed_one_does_not_change', async ({ page }, info) => {
	const email = await setup(page, info, 'corrected');
	await rateOn(page, info, email, crToday());
	const dialog = await openForm(page);
	await chooseCrc(dialog);
	await typed(dialog).fill('10000');
	await expect(account(dialog)).toHaveValue('20.00');
	await account(dialog).fill('19.90');
	await expect(dialog.getByText('Corrected', { exact: true })).toBeVisible();
	await expect(dialog.getByTestId('entry-rate')).toContainText('Effective rate ₡502.51 per $1');
	await expect(typed(dialog)).toHaveValue('10000');
	await dialog.getByRole('radio', { name: 'E2E Food' }).click();
	await save(dialog).click();
	await expect(dialog).toHaveCount(0);
	expect(await entries(page, info)).toMatchObject([{ amount: '-19.9000', original_amount: '10000.0000', original_currency: 'CRC' }]);
	// Reopened, the corrected amount is what was saved; only the explicit button recalculates it.
	await page.getByRole('button', { name: /E2E Food/ }).click();
	const edit = page.getByRole('dialog', { name: 'Edit entry' });
	await expect(typed(edit)).toHaveValue('19.90');
	await chooseCrc(edit);
	await expect(typed(edit)).toHaveValue('10000.00');
	await expect(account(edit)).toHaveValue('19.90');
	await edit.getByRole('button', { name: /^Recalculate with the rate of/ }).click();
	await expect(account(edit)).toHaveValue('20.00');
});

test('an_earlier_rate_is_used_and_named', async ({ page }, info) => {
	const email = await setup(page, info, 'earlier');
	await rateOn(page, info, email, '2020-06-15');
	const dialog = await openForm(page);
	await chooseCrc(dialog);
	await dialog.getByLabel('Date', { exact: true }).fill('2020-06-17');
	await typed(dialog).fill('10000');
	await expect(account(dialog)).toHaveValue('20.00');
	await expect(dialog.getByTestId('entry-rate')).toContainText('of 15/06/20 (manual), the latest day with a rate on or before 17/06/20');
});

test('without_a_rate_the_form_asks_for_the_account_amount', async ({ page }, info) => {
	await setup(page, info, 'norate');
	const dialog = await openForm(page);
	await chooseCrc(dialog);
	await dialog.getByLabel('Date', { exact: true }).fill('2015-01-05');
	await typed(dialog).fill('10000');
	await expect(dialog.getByRole('alert')).toContainText('No exchange rate from CRC to USD for that date.');
	await expect(account(dialog)).toHaveValue('');
	await dialog.getByRole('radio', { name: 'E2E Food' }).click();
	await expect(save(dialog)).toBeDisabled();
	await account(dialog).fill('19.50');
	await expect(save(dialog)).toBeEnabled();
	await save(dialog).click();
	await expect(dialog).toHaveCount(0);
	expect(await entries(page, info, '2015-01')).toMatchObject([{ amount: '-19.5000', original_amount: '10000.0000', original_currency: 'CRC' }]);
});

test('a_currency_with_no_pair_rate_asks_for_the_amount', async ({ page }, info) => {
	await setup(page, info, 'nopair');
	const dialog = await openForm(page);
	await dialog.getByRole('button', { name: 'Currency: USD. Change' }).click();
	await page.getByRole('radio', { name: /^EUR/ }).click();
	await typed(dialog).fill('10');
	await expect(dialog.getByRole('alert')).toContainText('No exchange rate between EUR and USD.');
});

test('the currency stays the account one for cuotas, splits and recurring entries', async ({ page }, info) => {
	await setup(page, info, 'blocked');
	const dialog = await openForm(page);
	const pill = dialog.getByRole('button', { name: 'Currency: USD. Change' });
	// Forward: turning cuotas on locks the pill with its reason.
	await dialog.getByRole('switch', { name: 'Pay in installments' }).click();
	await expect(pill).toHaveAttribute('aria-disabled', 'true');
	await expect(dialog.getByText('Cuotas and recurring entries are recorded in the account currency (USD)')).toBeVisible();
	await dialog.getByRole('switch', { name: 'Pay in installments' }).click();
	// Reverse: another currency locks cuotas and repeat.
	await chooseCrc(dialog);
	await expect(dialog.getByRole('button', { name: 'Pay in installments' })).toHaveAttribute('aria-disabled', 'true');
	await dialog.getByRole('button', { name: 'Show more' }).click();
	await expect(dialog.getByRole('checkbox', { name: 'Repeat' })).toBeDisabled();
	await expect(dialog.getByText('Not available with another currency.').first()).toBeVisible();
});

test('an_installment_entry_cannot_change_currency', async ({ page }, info) => {
	await setup(page, info, 'cuota');
	const accountId = ((await (await page.request.get('/api/accounts')).json()) as { id: string }[])[0].id;
	await api(page, info, 'post', '/api/entries', { kind: 'expense', amount: '30', account_id: accountId, occurred_at: `${crToday()}T00:05`, description: 'E2E cuota', installments: 3, idempotency_key: crypto.randomUUID() });
	await page.goto('/expenses');
	await page.getByRole('button', { name: /E2E cuota/ }).click();
	const edit = page.getByRole('dialog', { name: 'Edit entry' });
	await expect(edit.getByRole('button', { name: 'Currency: USD. Change' })).toHaveAttribute('aria-disabled', 'true');
	await expect(edit.getByText('Cuotas are always in the account currency (USD)')).toBeVisible();
});

test('moving_to_an_account_with_no_rate_pair_clears_the_amount', async ({ page }, info) => {
	const email = await setup(page, info, 'move');
	await api(page, info, 'post', '/api/accounts', { name: 'E2E EUR', currency: 'EUR', type: 'bank', initial_balance: '0' });
	await api(page, info, 'post', '/api/accounts', { name: 'E2E CRC', currency: 'CRC', type: 'bank', initial_balance: '0' });
	await rateOn(page, info, email, crToday());
	const dialog = await openForm(page);
	await dialog.getByLabel('Account', { exact: true }).selectOption({ label: 'E2E CRC · CRC' });
	await dialog.getByRole('button', { name: 'Currency: CRC. Change' }).click();
	await page.getByRole('radio', { name: /^USD/ }).click();
	await typed(dialog).fill('10');
	await expect(dialog.getByLabel('Amount in CRC')).not.toHaveValue('');
	await dialog.getByLabel('Account', { exact: true }).selectOption({ label: 'E2E EUR · EUR' });
	await expect(dialog.getByRole('alert')).toContainText('No exchange rate between USD and EUR.');
	await expect(dialog.getByLabel('Amount in EUR')).toHaveValue('');
	await dialog.getByRole('radio', { name: 'E2E Food' }).click();
	await expect(save(dialog)).toBeDisabled();
});

test('an_entry_with_an_original_keeps_split_and_cuotas', async ({ page }, info) => {
	await setup(page, info, 'keeps');
	const accountId = ((await (await page.request.get('/api/accounts')).json()) as { id: string }[])[0].id;
	await api(page, info, 'post', '/api/entries', { kind: 'expense', amount: '20', account_id: accountId, occurred_at: `${crToday()}T00:05`, description: 'E2E imported', original_amount: '10000', original_currency: 'CRC', idempotency_key: crypto.randomUUID() });
	await page.goto('/expenses');
	await page.getByRole('button', { name: /E2E imported/ }).click();
	const edit = page.getByRole('dialog', { name: 'Edit entry' });
	await expect(typed(edit)).toHaveValue('20.00');
	await expect(edit.getByRole('button', { name: 'Convert to installments' })).not.toHaveAttribute('aria-disabled', 'true');
	await edit.getByRole('button', { name: 'Show more' }).click();
	await expect(edit.getByRole('button', { name: 'Split between categories' })).not.toHaveAttribute('aria-disabled', 'true');
});

test('a_saved_amount_comes_back_when_the_typed_amount_does', async ({ page }, info) => {
	const email = await setup(page, info, 'restore');
	await rateOn(page, info, email, crToday());
	const accountId = ((await (await page.request.get('/api/accounts')).json()) as { id: string }[])[0].id;
	await api(page, info, 'post', '/api/entries', { kind: 'expense', amount: '20', account_id: accountId, occurred_at: `${crToday()}T00:05`, description: 'E2E restore', original_amount: '10000', original_currency: 'CRC', idempotency_key: crypto.randomUUID() });
	await page.goto('/expenses');
	await page.getByRole('button', { name: /E2E restore/ }).click();
	const edit = page.getByRole('dialog', { name: 'Edit entry' });
	await chooseCrc(edit);
	await typed(edit).fill('10100');
	await expect(account(edit)).toHaveValue('20.20');
	await typed(edit).fill('10000');
	await expect(account(edit)).toHaveValue('20.00');
	await expect(edit.getByText('Saved', { exact: true })).toBeVisible();
	await typed(edit).fill('');
	await typed(edit).fill('10000');
	await expect(account(edit)).toHaveValue('20.00');
	await expect(edit.getByText('Saved', { exact: true })).toBeVisible();
	// Edited by hand while the original stays: flagged, and the typed amount is said not to change.
	await account(edit).fill('19.90');
	await expect(edit.getByText('Corrected', { exact: true })).toBeVisible();
	await expect(edit.getByText('does not change')).toBeVisible();
});
