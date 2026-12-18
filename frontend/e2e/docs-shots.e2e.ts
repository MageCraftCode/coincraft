import { mkdirSync } from 'node:fs';
import { resolve } from 'node:path';
import { expect, test, type Page } from '@playwright/test';
import { ADMIN, PW, crAt, crToday, makeUser, sql } from './helpers';

// Generator of the documentation screenshots (docs/book/src/images). Not a test: it only runs when
// DOCS_SHOTS=<output dir> is set, in the desktop project, e.g. `just docs-shots`. It seeds fictitious data through the
// real API, one demo user per scene, and writes every image under its existing file name. A failing step is named after
// the image it was producing.
// Dates: the API clock is the real one, so the data is relative to today (this month, the three before, the next
// weeks) and the generator needs a day between the 8th and three days before month end. Bank mail comes from the fake
// mailbox (cargo feature `e2e-fake-mail`): its fixtures are from Nov 2023 and `+today` adds one charge dated now.
const OUT = process.env.DOCS_SHOTS;
test.skip(!OUT, 'DOCS_SHOTS=<output dir> generates the documentation screenshots');
test.use({ timezoneId: 'America/Costa_Rica', locale: 'en-US', viewport: { width: 1440, height: 900 } });

const MAILBOX_PASSWORD = 'e2e fake app password';
const FAKE_TOKEN = `cc_EXAMPLE_FAKE_TOKEN_${'0'.repeat(17)}`;
const DEMO_USERS = ['lucia@example.test', 'marco@example.test', 'alex@example.com', 'sam@example.com', 'casey@example.com', 'jordan@example.com', 'riley@example.com'];
let adminName: string | null = null; // the shared admin's own display name, put back at the end
const FX_DAYS = ['2023-11-09', '2023-11-10'];

const TODAY = crToday();
const YM = TODAY.slice(0, 7);
const DOM = Number(TODAY.slice(8));
const LAST = new Date(Date.UTC(Number(TODAY.slice(0, 4)), Number(TODAY.slice(5, 7)), 0)).getUTCDate();
const pad = (n: number) => String(n).padStart(2, '0');
const thisMonth = (day: number) => `${YM}-${pad(day)}`;
/** `day` (up to 28) of the month `delta` months from this one. */
const monthDay = (delta: number, day: number) => new Date(Date.UTC(Number(TODAY.slice(0, 4)), Number(TODAY.slice(5, 7)) - 1 + delta, day)).toISOString().slice(0, 10);
const shift = (days: number) => new Date(Date.parse(`${TODAY}T12:00:00Z`) + days * 864e5).toISOString().slice(0, 10);
/** `days` from today, held inside this month so it still shows in this month's Planned block. */
const ahead = (days: number) => shift(Math.min(days, LAST - DOM));

const origin = () => new URL(test.info().project.use.baseURL!).origin;
type Id = { id: string };
async function api<T = Id>(page: Page, method: 'get' | 'post' | 'put' | 'patch', path: string, data?: object): Promise<T> {
	const res = await page.request[method](`/api${path}`, { data, headers: { origin: origin() } });
	const body = await res.text();
	expect(res.ok(), `${method.toUpperCase()} ${path}: ${body}`).toBe(true);
	return (body ? JSON.parse(body) : null) as T;
}
const key = () => crypto.randomUUID();
const loginAsAdmin = (page: Page) => api(page, 'post', '/auth/login', { email: ADMIN, password: PW });

async function snap(page: Page, file: string, clip?: { x: number; y: number; width: number; height: number }) {
	await page.waitForTimeout(400); // transitions and fetched lists settle; animations are also disabled below
	await page.screenshot({ path: resolve(OUT!, file), animations: 'disabled', caret: 'hide', ...(clip && { clip }) });
}
const image = <T>(file: string, body: () => Promise<T>) => test.step(file, body);
const phone = (page: Page) => page.setViewportSize({ width: 390, height: 844 });
const desktop = (page: Page) => page.setViewportSize({ width: 1440, height: 900 });

/** A new demo user, left signed in. */
async function demoUser(page: Page, email: string, name: string, theme: 'dark' | 'light' = 'dark') {
	await makeUser(page, email);
	await api(page, 'patch', '/me', { display_name: name, theme });
}

/** Mailbox from the fake source, active, with the card BAC ····1111 mapped to `account`. */
async function connectMailbox(page: Page, address: string, account: Id, usdMailToo = false) {
	await api(page, 'put', '/bank-import/source', { address, password: MAILBOX_PASSWORD, book_from: '2000-01-01' });
	await api(page, 'post', '/bank-import/dry-run', {});
	await api(page, 'put', '/bank-import/account-map', { bank: 'BAC', hint: 'card', digits: '1111', currency: 'CRC', account_id: account.id });
	// the same card also mapped in USD to a colones account: its dollar mail waits as a currency mismatch (review-foreign.png)
	if (usdMailToo) await api(page, 'put', '/bank-import/account-map', { bank: 'BAC', hint: 'card', digits: '1111', currency: 'USD', account_id: account.id });
	await api(page, 'post', '/bank-import/activate', {});
	await api(page, 'post', '/bank-import/run', {});
}

test('documentation screenshots', async ({ page, context }, info) => {
	test.skip(info.project.name !== 'desktop', 'one viewport set; the generator resizes the page itself');
	test.setTimeout(900_000);
	if (DOM < 8 || DOM > LAST - 3) throw new Error(`Run the generator between the 8th and ${LAST - 3}th of the month (today is day ${DOM}): the demo data needs a month already under way and room for planned charges.`);
	mkdirSync(resolve(OUT!), { recursive: true });
	await context.grantPermissions(['clipboard-read', 'clipboard-write']);
	await page.emulateMedia({ reducedMotion: 'reduce' });
	const cleanup = () => sql(`DELETE FROM app_user WHERE email IN (${DEMO_USERS.map((e) => `'${e}'`).join(', ')}); DELETE FROM fx_rate WHERE source = 'manual' AND day IN (${FX_DAYS.map((d) => `'${d}'`).join(', ')});`);
	cleanup(); // a previous run that died halfway
	try {
		await adminScreens(page);
		await loginAsAdmin(page);
		for (const day of FX_DAYS) await api(page, 'put', `/admin/fx/rates/${day}`, { buy: '505', sell: '513' }); // the suggestion of the dollar purchase in Review
		await plannedBlock(page);
		await bankRules(page);
		await reviewLink(page);
		await bankWizard(page);
		await mainScenes(page);
	} finally {
		await loginAsAdmin(page).catch(() => undefined);
		await api(page, 'patch', '/me', { theme: 'dark' }).catch(() => undefined);
		sql(`UPDATE app_user SET display_name = ${adminName === null ? 'NULL' : `'${adminName.replaceAll("'", "''")}'`} WHERE email = '${ADMIN}'`);
		cleanup();
	}
});

/** policy.png, activity and delete-user dialog: the shared admin, light, with two throwaway users. */
async function adminScreens(page: Page) {
	await makeUser(page, 'lucia@example.test');
	await makeUser(page, 'marco@example.test');
	// a handful of real sign-ins of one throwaway user is what the activity log shows: the shared admin's history is huge
	for (let i = 0; i < 5; i++) await api(page, 'post', '/auth/login', { email: 'lucia@example.test', password: PW });
	await loginAsAdmin(page);
	const me = await api<{ display_name: string | null }>(page, 'get', '/me');
	adminName = me.display_name;
	await api(page, 'patch', '/me', { theme: 'light', display_name: 'Admin Demo' });
	// leftover notices of the shared admin put a badge on the bell
	const notes = await api<{ id: string }[] | { items: { id: string }[] }>(page, 'get', '/notifications');
	for (const n of Array.isArray(notes) ? notes : notes.items) await api(page, 'post', `/notifications/${n.id}/read`);
	const panel = page.getByRole('tabpanel', { name: 'Administration' });

	await image('admin-policy.png', async () => {
		await page.goto('/settings?tab=admin&sub=policy');
		await expect(panel.getByText(/^Without 2FA today/)).toBeVisible();
		await snap(page, 'admin-policy.png');
	});
	await image('admin-activity.png', async () => {
		await page.goto('/settings?tab=admin&sub=log');
		const log = page.getByRole('tabpanel', { name: 'Activity log' });
		await expect(log.getByRole('heading', { name: 'Activity log' })).toBeVisible();
		const mine = await log.locator('#log-user').locator('option', { hasText: 'lucia' }).first().getAttribute('value');
		await log.locator('#log-user').selectOption(mine!);
		await expect(log.getByText('Sign-in', { exact: true }).filter({ visible: true }).first()).toBeVisible();
		await snap(page, 'admin-activity.png');
	});
	await image('admin-delete-user.png', async () => {
		await page.goto('/settings?tab=admin');
		await panel.getByRole('button', { name: 'Delete lucia@example.test' }).click();
		await expect(page.getByRole('dialog', { name: /^Delete / }).getByLabel('Your administrator password')).toBeVisible();
		await snap(page, 'admin-delete-user.png');
	});
	await api(page, 'patch', '/me', { theme: 'dark' });
	sql(`DELETE FROM app_user WHERE email IN ('lucia@example.test', 'marco@example.test')`);
}

/** planned-block.png: light, recurring charges still to come this month above what already happened. */
async function plannedBlock(page: Page) {
	await demoUser(page, 'casey@example.com', 'Casey Demo', 'light');
	const account = await api(page, 'post', '/accounts', { name: 'Debit Card', type: 'card', currency: 'CRC', initial_balance: '600000' });
	const cat = (name: string, icon?: string) => api(page, 'post', '/categories', { name, kind: 'expense', icon });
	const [health, streaming, utilities, insurance, groceries] = [await cat('Health'), await cat('Streaming', 'tv'), await cat('Utilities', 'zap'), await cat('Insurance', 'shield-check'), await cat('Groceries', 'shopping-cart')];
	const rule = (category: Id, description: string, amount: string, freq: 'weekly' | 'monthly' | 'yearly', anchor: string, variable = false) =>
		api(page, 'post', '/rules', { account_id: account.id, kind: 'expense', amount, category_id: category.id, description, freq, anchor, variable });
	await rule(health, 'Gym pass', '12000', 'weekly', ahead(1));
	await rule(streaming, 'Streaming subscription', '4790', 'monthly', ahead(2));
	await rule(utilities, 'Electricity', '38900', 'monthly', ahead(3), true);
	await rule(insurance, 'Insurance premium', '95000', 'yearly', ahead(4));
	const expense = (category: Id, description: string, amount: string, at: string) =>
		api(page, 'post', '/entries', { kind: 'expense', amount, account_id: account.id, category_id: category.id, description, occurred_at: at, idempotency_key: key() });
	await expense(groceries, 'Supermarket', '18250', `${shift(-1)}T10:00`);
	await expense(utilities, 'Water bill', '26400', `${shift(-3)}T11:00`);

	await image('planned-block.png', async () => {
		await page.goto('/expenses');
		await expect(page.getByRole('button', { name: /Planned in/ })).toHaveAttribute('aria-expanded', 'true');
		await snap(page, 'planned-block.png');
	});
}

/** bank-rule-links.png and bank-rules-list.png: light, a merchant rule that pays two planned charges (the flow of rule-link.e2e.ts). */
async function bankRules(page: Page) {
	await demoUser(page, 'jordan@example.com', 'Jordan Demo', 'light');
	await api(page, 'put', '/bank-import/source', { address: 'jordan.demo@example.com', password: MAILBOX_PASSWORD, book_from: '2000-01-01' });
	await api(page, 'post', '/bank-import/dry-run', {});
	await api(page, 'post', '/bank-import/activate', {});
	const account = await api(page, 'post', '/accounts', { name: 'Debit Card', type: 'bank', currency: 'CRC', initial_balance: '0' });
	const category = await api(page, 'post', '/categories', { name: 'Home and utilities', kind: 'expense' });
	const rule = (description: string, amount: string, anchor: string, variable = false, kind = 'expense') =>
		api(page, 'post', '/rules', { account_id: account.id, kind, amount, category_id: kind === 'expense' ? category.id : undefined, description, freq: 'monthly', anchor, variable });
	await rule('Internet', '27415', ahead(1));
	await rule('Cellphone', '12084.29', ahead(2), true);
	await rule('Salary', '612000', ahead(3), false, 'income');

	await page.goto('/settings?tab=bank-import');
	await page.getByRole('button', { name: 'New rule' }).click();
	const dialog = page.getByRole('dialog', { name: 'New rule' });
	await dialog.getByRole('textbox', { name: 'Merchant' }).fill('FIBRANET TELECOM CIUDAD EJEMPLO CR');
	await dialog.getByLabel('Category').selectOption(category.id);
	await dialog.getByRole('button', { name: 'Link planned charge' }).click();
	const picker = page.getByRole('dialog', { name: 'Link planned charge' });
	await picker.getByRole('checkbox', { name: 'Internet' }).check();
	await picker.getByRole('checkbox', { name: 'Cellphone' }).check();
	await picker.getByRole('button', { name: 'Link 2 charges' }).click();
	await dialog.getByLabel('Amount margin of Internet').fill('2000');
	await dialog.getByLabel('Days of margin of Internet').fill('7');
	await dialog.getByLabel('Amount margin of Cellphone').fill('5000');
	await dialog.getByLabel('Days of margin of Cellphone').fill('3');
	await dialog.getByLabel('Amount margin of Internet').click(); // blur: the margin is grouped like other amounts
	await expect(dialog.getByLabel('Amount margin of Cellphone')).toHaveValue('5,000.00');
	await image('bank-rule-links.png', () => snap(page, 'bank-rule-links.png'));
	await dialog.getByRole('button', { name: 'Create rule' }).click();
	await expect(dialog).toBeHidden();
	await image('bank-rules-list.png', async () => {
		await expect(page.getByRole('listitem').filter({ hasText: 'fibranet telecom ciudad ejemplo' })).toContainText('2 planned charges');
		await snap(page, 'bank-rules-list.png');
	});
}

/** review-link.png: light, a bank charge outside every margin offered the planned charges (the flow of review-link.e2e.ts). */
async function reviewLink(page: Page) {
	await demoUser(page, 'riley@example.com', 'Riley Demo', 'light');
	const account = await api(page, 'post', '/accounts', { name: 'Debit Card', type: 'bank', currency: 'CRC', initial_balance: '0' });
	const category = await api(page, 'post', '/categories', { name: 'Home and utilities', kind: 'expense' });
	const rule = (description: string, amount: string) => api(page, 'post', '/rules', { account_id: account.id, kind: 'expense', amount, category_id: category.id, description, freq: 'monthly', anchor: TODAY });
	const internet = await rule('Internet', '27415');
	const cellphone = await rule('Cellphone', '12084.29');
	await rule('Water', '9200');
	await api(page, 'put', '/bank-import/rules', { merchant: 'COMERCIO PRUEBA 1', category_id: category.id, links: [{ rule_id: internet.id, amount_tolerance: '2000', match_days: 3 }, { rule_id: cellphone.id, amount_tolerance: '5000', match_days: 3 }] });
	await connectMailbox(page, 'riley.demo+today@example.com', account);

	await image('review-link.png', async () => {
		await page.goto('/review');
		await page.getByRole('tab', { name: /^To decide/ }).click();
		const card = page.getByRole('listitem').filter({ hasText: '₡20,000.00' }).filter({ hasText: 'COMERCIO PRUEBA 1' });
		await card.getByRole('button', { name: 'Link to planned charge' }).click();
		const dialog = page.getByRole('dialog', { name: 'Link to planned charge' });
		await dialog.locator('section').filter({ hasText: 'Other charges of the account' }).getByRole('radio', { name: /^Water / }).check();
		await expect(dialog.getByRole('checkbox', { name: /Always link this merchant/ })).toBeChecked();
		await snap(page, 'review-link.png');
	});
}

/** bank-import-wizard.png: dark, step 2 of the wizard after a successful connection test. */
async function bankWizard(page: Page) {
	await demoUser(page, 'sam@example.com', 'Sam Demo');
	await image('bank-import-wizard.png', async () => {
		await page.goto('/settings?tab=bank-import');
		await page.getByRole('checkbox', { name: /I understand/ }).check();
		await page.getByRole('button', { name: 'Continue' }).click();
		await page.getByLabel('Email address').fill('sam.demo@example.com');
		await page.getByRole('textbox', { name: 'App password' }).fill(MAILBOX_PASSWORD);
		await page.getByRole('button', { name: 'Test connection' }).click();
		await expect(page.getByRole('status')).toContainText('bank emails found');
		await snap(page, 'bank-import-wizard.png');
	});
}

/** The dark demo user all the other images show: a month of expenses and incomes, budgets, an installment plan, rules, bank mail. */
async function mainScenes(page: Page) {
	await demoUser(page, 'alex@example.com', 'Alex Demo');
	const account = (name: string, type: string, currency: string, initial: string) => api(page, 'post', '/accounts', { name, type, currency, initial_balance: initial });
	await account('Cash Demo', 'cash', 'CRC', '150000');
	const [visa, savings, dollars] = [await account('Visa Demo', 'card', 'CRC', '0'), await account('Savings Demo', 'bank', 'CRC', '2500000'), await account('Dollar Wallet', 'bank', 'USD', '500')];
	const category = (name: string, icon: string, color: string, kind = 'expense') => api(page, 'post', '/categories', { name, kind, icon, color });
	const [dining, electronics, groceries, health, home, leisure, transport] = [
		await category('Dining out', 'utensils', '#f97316'), await category('Electronics', 'zap', '#eab308'), await category('Groceries', 'shopping-cart', '#22c55e'), await category('Health', 'heart-pulse', '#ef4444'),
		await category('Home', 'house', '#6366f1'), await category('Leisure', 'clapperboard', '#ec4899'), await category('Transport', 'bus', '#06b6d4')
	];
	const [salary, freelance] = [await category('Salary', 'banknote', '#16a34a', 'income'), await category('Freelance', 'briefcase', '#0ea5e9', 'income')];
	const weekend = await api(page, 'post', '/tags', { name: 'weekend' });

	const entry = (kind: 'expense' | 'income', acc: Id, cat: Id, description: string, amount: string, at: string, extra: object = {}) =>
		api(page, 'post', '/entries', { kind, amount, account_id: acc.id, category_id: cat.id, description, occurred_at: at, idempotency_key: key(), ...extra });
	const spend = (acc: Id, cat: Id, description: string, amount: string, at: string, extra?: object) => entry('expense', acc, cat, description, amount, at, extra);
	// the three months before: enough for the graphs, the planning history and the month totals
	for (const [delta, bump] of [[-1, 0], [-2, 3000], [-3, 6000]] as const) {
		await entry('income', savings, salary, 'Salary Demo', '1450000', `${monthDay(delta, 1)}T08:00`);
		await spend(savings, home, 'Landlord Demo', '420000', `${monthDay(delta, 3)}T09:00`);
		await spend(visa, groceries, 'Super Demo', String(80000 + bump), `${monthDay(delta, 10)}T18:00`);
		await spend(visa, transport, 'Fuel Demo', '25000', `${monthDay(delta, 12)}T08:00`);
		await spend(visa, dining, 'Café Demo', '40000', `${monthDay(delta, 17)}T13:00`);
		await spend(visa, leisure, 'Cinema Demo', String(30000 + bump), `${monthDay(delta, 21)}T20:00`);
	}
	// this month
	await entry('income', savings, salary, 'Salary Demo', '1450000', `${thisMonth(1)}T08:00`);
	await entry('income', savings, freelance, 'Design project Demo', '320000', `${thisMonth(5)}T16:00`);
	await spend(savings, home, 'Landlord Demo', '420000', `${thisMonth(2)}T09:00`);
	await spend(visa, transport, 'Fuel Demo', '6000', `${thisMonth(2)}T08:00`);
	await spend(visa, home, 'Internet Demo', '28500', `${thisMonth(3)}T10:00`);
	await spend(visa, health, 'Pharmacy Demo', '24000', `${thisMonth(3)}T17:00`);
	await spend(visa, groceries, 'Market Demo', '24676', `${thisMonth(4)}T11:00`);
	await spend(visa, leisure, 'Concert Demo', '48690', `${thisMonth(5)}T21:00`, { tag_ids: [weekend.id] });
	await spend(visa, dining, 'Burger Demo', '15355', `${thisMonth(6)}T20:00`, { tag_ids: [weekend.id] });
	await spend(visa, leisure, 'Cinema Demo', '28000', `${thisMonth(6)}T19:00`);
	await spend(visa, groceries, 'Super Demo', '15000', `${thisMonth(7)}T12:00`);
	await spend(visa, transport, 'Bus Demo', '5896', `${shift(-4)}T07:45`);
	await spend(visa, dining, 'Café Demo', '10071', `${shift(-3)}T09:20`);
	await spend(dollars, leisure, 'Streaming Demo', '29.99', `${shift(-3)}T10:00`, { fx_override: '507' });
	await spend(visa, groceries, 'Super Demo', '38000', `${shift(-1)}T18:10`);
	await spend(visa, dining, 'Café Demo', '9800', crAt('07:30'));
	// a 512,000 laptop in 12 installments: the 2nd is this month's, already paid
	await spend(visa, electronics, 'Laptop Demo', '512000', `${monthDay(-1, DOM - 5)}T14:00`, { installments: 12, tag_ids: [weekend.id] });
	// what is still to come
	const rule = (acc: Id, cat: Id, kind: 'expense' | 'income', description: string, amount: string, days: number) =>
		api(page, 'post', '/rules', { account_id: acc.id, kind, amount, category_id: cat.id, description, freq: 'monthly', anchor: shift(days) });
	await rule(savings, home, 'expense', 'Landlord Demo', '420000', 3);
	await rule(visa, home, 'expense', 'Internet Demo', '28500', 6);
	await rule(dollars, leisure, 'expense', 'Streaming Demo', '29.99', 7);
	await rule(savings, salary, 'income', 'Salary Demo', '1450000', 10);
	for (const [cat, name, limit] of [[groceries, 'Groceries', '300000'], [dining, 'Dining out', '80000'], [leisure, 'Leisure', '120000'], [transport, 'Transport', '40000']] as const)
		await api(page, 'post', '/budgets', { name, category_id: cat.id, limit });
	await connectMailbox(page, 'alex.demo+today@example.com', visa, true);

	await image('overview.png', async () => {
		await page.goto('/');
		await expect(page.getByTestId('headline')).toBeVisible();
		await page.getByRole('group', { name: /^Expenses and income per day/ }).getByRole('button').nth(4).hover(); // the freelance income
		await snap(page, 'overview.png');
	});
	await image('expenses.png', async () => {
		await page.goto('/expenses');
		await expect(page.getByRole('button', { name: /Café Demo/ }).first()).toBeVisible();
		await page.mouse.move(700, 700);
		await snap(page, 'expenses.png');
	});
	await image('graphs-expenses.png', async () => {
		await page.goto('/graphs/expenses');
		await expect(page.getByText('Total by month')).toBeVisible();
		await page.mouse.move(700, 880);
		await snap(page, 'graphs-expenses.png');
	});
	await image('budgets.png', async () => {
		await page.goto('/budgets');
		await expect(page.getByRole('article', { name: 'Groceries' })).toBeVisible();
		await page.mouse.move(700, 880);
		await snap(page, 'budgets.png');
	});
	await image('planning.png', async () => {
		await page.goto('/planning');
		await expect(page.getByRole('heading', { name: 'Upcoming' })).toBeVisible();
		await expect(page.getByText('No upcoming entries.')).toHaveCount(0);
		await snap(page, 'planning.png');
	});
	await image('review.png', async () => {
		await page.goto('/review');
		const row = page.getByRole('listitem').filter({ hasText: 'COMERCIO PRUEBA 1' }).first();
		await row.locator('> button').click();
		await expect(page.getByRole('complementary').last().getByRole('button', { name: 'Accept', exact: true })).toBeVisible();
		await snap(page, 'review.png');
	});
	await image('review-foreign.png', async () => {
		// the fixture mails are from Nov 2023, so look at that month
		await page.evaluate(() => localStorage.setItem('pw.period', JSON.stringify({ month: '2023-11', from: null, to: null, excluded: [] })));
		await page.reload();
		await page.getByRole('tab', { name: /^Unassigned account/ }).click();
		await expect(page.getByTestId('fx-suggestion')).toBeVisible();
		await snap(page, 'review-foreign.png');
		await page.evaluate(() => localStorage.removeItem('pw.period'));
	});

	await image('installment-new.png', async () => {
		await page.goto('/expenses');
		await page.getByRole('button', { name: 'New entry' }).click();
		const dialog = page.getByRole('dialog', { name: 'New expense' });
		await dialog.getByLabel('Amount').fill('512000');
		await dialog.getByRole('switch', { name: 'Pay in installments' }).click();
		await expect(dialog.getByRole('status')).toContainText('12 × ₡42,666.67');
		await snap(page, 'installment-new.png');
		await page.keyboard.press('Escape');
		await expect(dialog).toHaveCount(0);
	});
	await image('installment-plan.png', async () => {
		await page.getByRole('button', { name: /Laptop Demo/ }).first().click();
		const sheet = page.getByRole('dialog', { name: 'Edit entry' });
		await expect(sheet.getByTestId('plan-card')).toContainText('Paid 2 of 12');
		await snap(page, 'installment-plan.png');
		await sheet.getByRole('button', { name: 'Early payoff' }).click();
		const payoff = page.getByRole('dialog', { name: 'Early payoff' });
		await expect(payoff).toContainText('Future (3 to 12), 10 installments');
		await expect(payoff.getByText(/^The plan is marked as paid/)).toBeVisible();
		await page.waitForTimeout(1000); // the dialog finishes growing to its content
		await image('installment-payoff.png', () => snap(page, 'installment-payoff.png'));
		await payoff.getByRole('button', { name: 'Cancel' }).click();
	});

	await image('settings-profile.png', async () => {
		await page.goto('/settings?tab=profile');
		await expect(page.getByRole('heading', { name: 'Danger zone' })).toBeVisible();
		await snap(page, 'settings-profile.png');
	});
	await image('purge-zone.png', async () => {
		await page.getByRole('heading', { name: 'Danger zone' }).evaluate((el) => el.closest('section')!.scrollIntoView({ block: 'end' }));
		await snap(page, 'purge-zone.png');
	});
	await image('purge-dialog.png', async () => {
		await page.getByRole('button', { name: 'Delete movements' }).click();
		await expect(page.getByRole('dialog', { name: 'Delete all my movements' })).toBeVisible();
		await snap(page, 'purge-dialog.png');
		await page.keyboard.press('Escape');
	});
	await image('settings-general.png', async () => {
		await page.goto('/settings?tab=general');
		await page.getByLabel('Financial month start').selectOption({ label: 'Day 5' }); // shown, not saved
		await expect(page.getByText(/^Example: /)).toBeVisible();
		await snap(page, 'settings-general.png');
	});
	await image('api-token-created.png', async () => {
		await page.goto('/settings?tab=tokens');
		await page.getByLabel('Token name').fill('claude-code');
		await page.getByRole('checkbox', { name: /^Entries/ }).check();
		await page.getByRole('button', { name: 'Create token' }).click();
		const dialog = page.getByRole('dialog', { name: 'Token created' });
		const token = await dialog.getByTestId('new-token').inputValue();
		// the real token is random: show a fixed fake one, on a fixed address, in the field and in the command
		await dialog.getByTestId('new-token').evaluate((el: HTMLInputElement, fake) => (el.value = fake), FAKE_TOKEN);
		await dialog.getByTestId('mcp-command').evaluate((el, [real, fake, host]) => (el.textContent = el.textContent!.replace(real, fake).replace(location.origin, host)), [token, FAKE_TOKEN, 'http://127.0.0.1:8095']);
		await snap(page, 'api-token-created.png');
		await dialog.getByTestId('new-token').evaluate((el: HTMLInputElement, real) => (el.value = real), token);
		await dialog.getByRole('button', { name: 'Copy', exact: true }).click();
		await dialog.getByRole('button', { name: 'Done' }).click();
		await expect(dialog).toBeHidden();
	});
	await image('api-tokens.png', async () => {
		await page.goto('/settings?tab=tokens');
		await expect(page.getByRole('listitem').filter({ hasText: 'claude-code' })).toBeVisible();
		await page.getByRole('checkbox', { name: /^Entries/ }).check();
		await snap(page, 'api-tokens.png');
	});
	await image('notifications.png', async () => {
		await page.goto('/settings?tab=notifications');
		const section = page.locator('section').filter({ has: page.getByRole('heading', { name: 'Alert on every transaction' }) });
		const toggle = section.getByRole('switch', { name: 'Alert on every transaction' });
		await toggle.click();
		await expect(toggle).toHaveAttribute('aria-checked', 'true');
		await section.evaluate((el) => el.scrollIntoView({ block: 'center' }));
		await page.waitForTimeout(400);
		const box = (await section.boundingBox())!;
		// 700 x 300 around the card: the end of the channel card above it, the card, the start of the next one
		await snap(page, 'notifications.png', { x: box.x - 13, y: box.y - 98, width: 700, height: 300 });
		await toggle.click(); // the alert stays off: it is off by default
	});

	await phone(page);
	await image('mobile-overview.png', async () => {
		await page.goto('/');
		await expect(page.getByTestId('headline')).toBeVisible();
		await snap(page, 'mobile-overview.png');
	});
	await image('mobile-expenses.png', async () => {
		await page.goto('/expenses');
		await expect(page.getByRole('button', { name: /Café Demo/ }).first()).toBeVisible();
		await snap(page, 'mobile-expenses.png');
	});
	await image('mobile-budgets.png', async () => {
		await page.goto('/budgets');
		await expect(page.getByRole('article', { name: 'Groceries' })).toBeVisible();
		await snap(page, 'mobile-budgets.png');
	});
	await image('mobile-review.png', async () => {
		await page.goto('/review');
		await expect(page.getByRole('listitem').filter({ hasText: 'COMERCIO PRUEBA 1' }).first()).toBeVisible();
		await snap(page, 'mobile-review.png');
	});
	await image('mobile-installment-new.png', async () => {
		await page.goto('/expenses');
		await page.getByRole('button', { name: 'New entry' }).click();
		const dialog = page.getByRole('dialog', { name: 'New expense' });
		await dialog.getByLabel('Amount').fill('512000');
		await dialog.getByRole('switch', { name: 'Pay in installments' }).click();
		await expect(dialog.getByRole('status')).toContainText('12 × ₡42,666.67');
		await dialog.getByRole('status').scrollIntoViewIfNeeded(); // the installments preview above the save button
		await snap(page, 'mobile-installment-new.png');
	});
	await desktop(page);
}
