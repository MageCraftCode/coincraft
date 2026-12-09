import { expect, test, type Page } from '@playwright/test';
import { makeUser, uniq } from './helpers';

// Fake mailbox (cargo feature `e2e-fake-mail`): the 4 fixture mails; a `+next` address adds a later mail of the
// first merchant, `+extra` adds an ignored one-time-code mail and one no template knows.
const PASSWORD = 'e2e fake app password';
const mobile = () => test.info().project.name === 'mobile';
const api = async (page: Page, method: 'post' | 'put', path: string, data?: object) => {
	const res = await page.request[method](`/api${path}`, { data, headers: { origin: new URL(test.info().project.use.baseURL!).origin } });
	expect(res.ok(), await res.text()).toBe(true);
	return res.json();
};
const get = async (page: Page, path: string) => (await page.request.get(`/api${path}`)).json();

/** The fixtures are from Nov 2023: look at that month. */
const lookAtNov2023 = (page: Page) => page.addInitScript(() => localStorage.setItem('pw.period', JSON.stringify({ month: '2023-11', from: null, to: null, excluded: [] })));

async function start(page: Page, tag: string, opts: { map?: boolean; address?: string; lang?: 'en' | 'es' } = {}) {
	await makeUser(page, uniq(`e2e-rq-${tag}-${test.info().project.name}@example.test`), opts.lang);
	const colones = (await api(page, 'post', '/accounts', { name: 'Visa colones', type: 'card', currency: 'CRC', initial_balance: '0' })) as { id: string };
	await api(page, 'put', '/bank-import/source', { address: opts.address ?? 'titular@example.com', password: PASSWORD, book_from: '2000-01-01' });
	await api(page, 'post', '/bank-import/dry-run');
	if (opts.map) await api(page, 'put', '/bank-import/account-map', { bank: 'BAC', hint: 'card', digits: '1111', currency: 'CRC', account_id: colones.id });
	await api(page, 'post', '/bank-import/activate');
	await api(page, 'post', '/bank-import/run');
	await lookAtNov2023(page);
	return colones;
}

test('accept_with_apply_always_teaches_the_next_import', async ({ page }) => {
	await start(page, 'learn', { map: true });
	const cat = (await api(page, 'post', '/categories', { name: 'E2E Super', kind: 'expense' })) as { id: string };
	await page.goto('/review');
	const row = page.getByRole('listitem').filter({ hasText: 'COMERCIO PRUEBA 1' });
	await expect(row).toBeVisible();
	await expect(row).toContainText('BAC ····1111');
	await expect(page.getByTestId('rq-status')).toContainText('Email reading active');
	const patched = page.waitForResponse((r) => r.request().method() === 'PATCH' && r.url().includes('/api/entries/'));
	if (mobile()) {
		await row.getByRole('button', { name: 'Change' }).click();
		await row.getByRole('radio', { name: 'E2E Super' }).click();
		await expect(row.getByRole('checkbox', { name: /Always apply to "COMERCIO PRUEBA 1"/ })).toBeChecked();
		await row.getByRole('button', { name: 'Accept', exact: true }).click();
	} else {
		await row.locator('> button').click();
		const side = page.getByRole('complementary').last();
		await side.getByRole('radio', { name: 'E2E Super' }).click();
		await expect(side.getByRole('checkbox', { name: /Always apply to "COMERCIO PRUEBA 1"/ })).toBeChecked();
		await side.getByRole('button', { name: 'Accept', exact: true }).click();
	}
	expect((await patched).request().postDataJSON().apply_always).toBe(true);
	await expect(row).toHaveCount(0);
	const rules = (await get(page, '/bank-import/rules')) as { merchant: string; category_id: string; origin: string }[];
	expect(rules).toMatchObject([{ merchant: 'comercio prueba 1', category_id: cat.id, origin: 'learned' }]);

	// The next import (a later mail of the same merchant) is guessed with that category.
	await api(page, 'put', '/bank-import/source', { address: 'titular+next@example.com' });
	await api(page, 'post', '/bank-import/run');
	const entries = (await get(page, '/entries?from=2023-11-01&to=2023-11-30')) as { description: string; amount: string; review_state: string; category: { name: string } | null }[];
	const next = entries.filter((e) => e.description === 'COMERCIO PRUEBA 1' && e.amount.startsWith('-4120'));
	expect(next).toHaveLength(1);
	expect(next[0].review_state).toBe('guessed');
	expect(next[0].category?.name).toBe('E2E Super');
	await page.reload();
	await expect(page.getByRole('listitem').filter({ hasText: 'COMERCIO PRUEBA 1' }).getByText('E2E Super')).toBeVisible();
});

test('unparsed_mail_becomes_a_movement', async ({ page }) => {
	await start(page, 'unparsed', { address: 'titular+extra@example.com' });
	await page.goto('/review');
	await page.getByRole('tab', { name: /^Not understood/ }).click();
	await expect(page.getByRole('tab', { name: 'Not understood · 1' })).toBeVisible();
	const row = page.getByRole('listitem').filter({ hasText: 'Estimado cliente' });
	await expect(row).toBeVisible();
	await row.getByRole('button', { name: 'Create movement' }).click();
	const dialog = page.getByRole('dialog', { name: 'Create movement from email' });
	await dialog.getByLabel('Amount').fill('1234.50');
	await dialog.getByLabel('Description').fill('E2E manual from mail');
	await dialog.getByRole('button', { name: 'Save' }).click();
	await expect(dialog).toBeHidden();
	await expect(page.getByRole('tab', { name: 'Not understood · 0' })).toBeVisible();
	// created now, not dated by the fixture
	const year = new Date().getFullYear();
	const entries = (await get(page, `/entries?from=${year}-01-01&to=${year}-12-31`)) as { description: string }[];
	expect(entries.map((e) => e.description)).toContain('E2E manual from mail');
	await api(page, 'post', '/bank-import/run');
	await expect(page.getByRole('tab', { name: 'Not understood · 0' })).toBeVisible();
});

test('private_ignore_rule_previews_matches_and_can_be_disabled', async ({ page }) => {
	const es = mobile();
	await start(page, 'ignore-rule', { address: 'titular+ignore@example.com', lang: es ? 'es' : 'en' });
	await page.goto('/review');
	const unparsed = (n: number) => page.getByRole('tab', { name: `${es ? 'Sin interpretar' : 'Not understood'} · ${n}` });
	await unparsed(2).click();
	const action = es ? 'Ignorar siempre correos como este' : 'Always ignore emails like this';
	await page.getByRole('button', { name: action }).first().click();
	const dialog = page.getByRole('dialog', { name: action });
	const subject = 'Aviso [Canales] + mantenimiento';
	await expect(dialog.getByText('bncr.fi.cr', { exact: true })).toBeVisible();
	await expect(dialog.getByText(subject, { exact: true })).toBeVisible();
	await expect(dialog.getByRole('listitem')).toHaveCount(2);
	const move = dialog.getByRole('checkbox');
	await expect(move).not.toBeChecked();
	await move.check();
	await dialog.getByRole('button', { name: es ? 'Guardar regla' : 'Save ignore rule' }).click();
	await expect(dialog).toBeHidden();
	await expect(unparsed(0)).toBeVisible();
	await page.getByRole('tab', { name: `${es ? 'Ignorados' : 'Ignored'} · 2` }).click();
	await expect(page.getByText(es ? /Coincide con tu regla privada/ : /Matches your private ignore rule/)).toHaveCount(2);

	await page.goto('/settings?tab=bank-import');
	const section = page.getByRole('region', { name: es ? 'Reglas privadas para ignorar correos' : 'Private ignore rules' });
	const rule = section.getByRole('switch', { name: new RegExp(`${es ? 'Desactivar' : 'Turn off'} bncr\\.fi\\.cr`) });
	await expect(section.getByText(subject, { exact: true })).toBeVisible();
	await expect(rule).toBeChecked();
	await rule.click();
	await expect(section.getByRole('switch')).not.toBeChecked();
	await page.reload();
	await expect(section.getByRole('switch')).not.toBeChecked();
	await api(page, 'put', '/bank-import/source', { address: 'titular+ignore-more@example.com' });
	await api(page, 'post', '/bank-import/run');
	await page.goto('/review');
	await expect(unparsed(1)).toBeVisible();
});

test('unassigned_account_assign_moves_movements_to_review', async ({ page }) => {
	await start(page, 'assign');
	await page.goto('/review');
	await expect(page.getByRole('heading', { name: 'To review · 0' })).toBeVisible();
	await page.getByRole('tab', { name: /^Unassigned account/ }).click();
	const group = page.getByRole('listitem').filter({ hasText: 'BAC · CRC' });
	await expect(group).toContainText('Card ····1111');
	await expect(group).toContainText('COMERCIO PRUEBA 1');
	await expect(page.getByRole('listitem').filter({ hasText: 'BAC · USD' })).toContainText('SERVICIO DEMO');
	await group.getByRole('button', { name: 'Assign account' }).click();
	const dialog = page.getByRole('dialog', { name: /Assign account · BAC Card ····1111 CRC/ });
	await dialog.getByLabel('Account').selectOption({ label: 'Visa colones' });
	await dialog.getByRole('button', { name: 'Assign', exact: true }).click();
	await expect(dialog).toBeHidden();
	await expect(page.getByRole('listitem').filter({ hasText: 'BAC · CRC' })).toHaveCount(0);
	await page.getByRole('tab', { name: /^To review/ }).click();
	await expect(page.getByRole('listitem').filter({ hasText: 'COMERCIO PRUEBA 1' })).toBeVisible();
});

test('ignored_tab_shows_reasons_and_can_create', async ({ page }) => {
	await start(page, 'ignored', { address: 'titular+extra@example.com' });
	await page.goto('/review');
	await page.getByRole('tab', { name: /^Ignored/ }).click();
	await expect(page.getByRole('tab', { name: 'Ignored · 1' })).toBeVisible();
	const row = page.getByRole('listitem').filter({ hasText: 'BAC · Verification code' });
	await expect(row).toContainText('Reason: One-time code or pre-authorisation');
	await expect(row).not.toContainText('bac.otp');
	await expect(row.getByTestId('direction')).toHaveText('No movement');
	await expect(row.getByRole('button', { name: 'Create movement' })).toBeVisible();
	await expect(row.getByRole('button', { name: 'Discard' })).toBeVisible();
});

test('retired_template_uses_fallback_label', async ({ page }) => {
	await makeUser(page, uniq(`e2e-retired-template-${test.info().project.name}@example.test`), 'en');
	await page.route('**/api/review/bank?tab=ignored', (route) => route.fulfill({ json: [{
		id: '00000000-0000-0000-0000-000000000001',
		received: '14/11/26 10:00',
		bank: 'BAC',
		template: 'bac.sinpe.out',
		outcome: 'ignored',
		excerpt: 'Correo de transferencia',
		related: [],
		suggestions: []
	}] }));
	await page.goto('/review');
	await page.getByRole('tab', { name: /^Ignored/ }).click();
	await expect(page.getByRole('listitem')).toContainText('Retired template');
});

test('live_ignored_templates_are_not_labelled_retired', async ({ page }) => {
	await makeUser(page, uniq(`e2e-live-ignored-${test.info().project.name}@example.test`), 'en');
	const row = (n: number, template: string) => ({ id: `00000000-0000-0000-0000-00000000000${n}`, received: '14/11/26 10:00', bank: 'BAC', template, outcome: 'ignored', excerpt: 'Correo', related: [], suggestions: [] });
	await page.route('**/api/review/bank?tab=ignored', (route) => route.fulfill({ json: [row(1, 'bac.transfer.copy'), row(2, 'user:bac.example:abc123')] }));
	await page.goto('/review');
	await page.getByRole('tab', { name: /^Ignored/ }).click();
	await expect(page.getByRole('listitem')).toHaveCount(2);
	await expect(page.getByRole('listitem').first()).toContainText('Bank notice');
	await expect(page.getByRole('listitem').first()).not.toContainText('Retired template');
	await expect(page.getByRole('listitem').last()).not.toContainText('Retired template');
});

test('retired_template_uses_fallback_label_in_spanish', async ({ page }) => {
	await makeUser(page, uniq(`e2e-retired-template-es-${test.info().project.name}@example.test`), 'es');
	await page.route('**/api/review/bank?tab=ignored', (route) => route.fulfill({ json: [{
		id: '00000000-0000-0000-0000-000000000001',
		received: '14/11/26 10:00',
		bank: 'BAC',
		template: 'bac.sinpe.out',
		outcome: 'ignored',
		excerpt: 'Correo de transferencia',
		related: [],
		suggestions: []
	}] }));
	await page.goto('/review');
	await page.getByRole('tab', { name: /^Ignorados/ }).click();
	await expect(page.getByRole('listitem')).toContainText('Plantilla retirada');
});

test('ignored_and_unparsed_labels_in_spanish', async ({ page }) => {
	await start(page, 'es', { address: 'titular+extra@example.com', lang: 'es' });
	await page.goto('/review');
	await page.getByRole('tab', { name: /^Ignorados/ }).click();
	const row = page.getByRole('listitem').filter({ hasText: 'BAC · Código de verificación' });
	await expect(row).toContainText('Motivo: Código de un solo uso');
	await expect(row).not.toContainText('bac.otp');
	await page.getByRole('tab', { name: /^Sin interpretar/ }).click();
	await expect(page.getByRole('listitem').filter({ hasText: 'Correo de BAC sin interpretar' })).toBeVisible();
	await page.getByRole('tab', { name: /^Por decidir/ }).click();
	await expect(page.getByRole('tab', { name: 'Por decidir · 0' })).toBeVisible();
});

test('dismiss_and_failed_assign_stay_inline', async ({ page }) => {
	await start(page, 'errors', { address: 'titular+extra@example.com' });
	await page.goto('/review');
	// a failing assign is reported in the dialog; the tabs stay
	await page.route('**/api/review/bank/*/assign-account', (route) => route.fulfill({ status: 409, contentType: 'application/json', body: JSON.stringify({ code: 'bad_state', message: 'x' }) }));
	await page.getByRole('tab', { name: /^Unassigned account/ }).click();
	await page.getByRole('listitem').filter({ hasText: 'BAC · CRC' }).getByRole('button', { name: 'Assign account' }).click();
	const dialog = page.getByRole('dialog', { name: /Assign account/ });
	await dialog.getByRole('button', { name: 'Create account' }).click();
	await expect(dialog.getByRole('combobox')).not.toHaveValue('');
	await dialog.getByRole('button', { name: 'Assign', exact: true }).click();
	await expect(dialog.getByRole('alert')).toContainText('not possible in the current state');
	await expect(page.getByRole('tab', { name: /^Unassigned account/ })).toBeVisible();
	await dialog.getByRole('button', { name: 'Cancel' }).click();
	// Discard takes the mail out of its queue
	await page.getByRole('tab', { name: /^Not understood/ }).click();
	await page.getByRole('listitem').filter({ hasText: 'Estimado cliente' }).getByRole('button', { name: 'Discard' }).click();
	await expect(page.getByRole('tab', { name: 'Not understood · 0' })).toBeVisible();
});

test('gbp_card_assigned_to_its_usd_account_and_confirmed_in_review', async ({ page }) => {
	await makeUser(page, uniq(`e2e-fx-${test.info().project.name}@example.test`));
	const usd = (await api(page, 'post', '/accounts', { name: 'Promerica 2222 USD', type: 'card', currency: 'USD', initial_balance: '0' })) as { id: string };
	await api(page, 'post', '/accounts', { name: 'Efectivo', type: 'cash', currency: 'CRC', initial_balance: '0' });
	await api(page, 'put', '/bank-import/source', { address: 'titular+gbp@example.com', password: PASSWORD, book_from: '2000-01-01' });
	await api(page, 'post', '/bank-import/dry-run');
	// the same card already maps in USD: that account is what the GBP hint suggests
	await api(page, 'put', '/bank-import/account-map', { bank: 'Promerica', hint: 'card', digits: '2222', currency: 'USD', account_id: usd.id });
	await page.goto('/settings?tab=bank-import');
	await page.getByRole('button', { name: 'Continue' }).click();
	const pick = page.getByLabel(/^Account for Promerica Card ····2222 · GBP/);
	await expect(pick.locator('option:checked')).toHaveText('Promerica 2222 USD · recommended');
	await expect(page.getByTestId('bank-acc-fx-help').filter({ hasText: 'GBP' })).toContainText('Purchases in GBP: you confirm the amount in USD in Review.');
	await expect(pick.locator('optgroup')).toHaveCount(2);
	await page.getByRole('button', { name: 'See preview' }).click();
	await expect(page.getByRole('heading', { name: 'Preview of the last 4 weeks' })).toBeVisible();
	await api(page, 'post', '/bank-import/activate');
	await api(page, 'post', '/bank-import/run');

	await page.goto('/review');
	await page.getByRole('tab', { name: /^Unassigned account/ }).click();
	const card = page.getByTestId('rq-fx').getByRole('listitem').filter({ hasText: 'CIUDAD DEMO' });
	await expect(card).toContainText('£76.47');
	await expect(card).toContainText('Promerica 2222 USD');
	const create = card.getByRole('button', { name: 'Create movement' });
	await expect(create).toBeDisabled();
	await card.getByLabel('Amount charged in USD').fill('97,30');
	await expect(card).toContainText('rate 1.272 USD/GBP');
	await create.click();
	await expect(card).toHaveCount(0);
	const entries = (await get(page, '/entries?from=2024-05-01&to=2024-05-31')) as { amount: string; currency: string; original_amount: string; original_currency: string; account_id: string }[];
	expect(entries).toMatchObject([{ amount: '-97.3000', currency: 'USD', original_amount: '76.4700', original_currency: 'GBP', account_id: usd.id }]);
	// the entry sheet shows what the bank mail charged
	await page.addInitScript(() => localStorage.setItem('pw.period', JSON.stringify({ month: '2024-05', from: null, to: null, excluded: [] })));
	await page.goto('/expenses');
	await page.getByRole('button', { name: /COMERCIO PRUEBA 12/ }).click();
	await expect(page.getByTestId('entry-original')).toHaveText('£76.47');
});

async function unmappedGbp(page: Page, tag: string) {
	await makeUser(page, uniq(`e2e-fx-${tag}-${test.info().project.name}@example.test`));
	await api(page, 'put', '/bank-import/source', { address: 'titular+gbp@example.com', password: PASSWORD, book_from: '2000-01-01' });
	await api(page, 'post', '/bank-import/dry-run');
	await api(page, 'post', '/bank-import/activate');
	return api(page, 'post', '/bank-import/run');
}

test('unmapped_gbp_mail_picks_the_recommended_usd_account_in_review', async ({ page }) => {
	await makeUser(page, uniq(`e2e-fx-rec-${test.info().project.name}@example.test`));
	const usd = (await api(page, 'post', '/accounts', { name: 'Promerica 2222 USD', type: 'card', currency: 'USD', initial_balance: '0' })) as { id: string };
	await api(page, 'put', '/bank-import/source', { address: 'titular+gbp@example.com', password: PASSWORD, book_from: '2000-01-01' });
	await api(page, 'post', '/bank-import/dry-run');
	await api(page, 'put', '/bank-import/account-map', { bank: 'Promerica', hint: 'card', digits: '2222', currency: 'USD', account_id: usd.id });
	await api(page, 'post', '/bank-import/activate');
	await api(page, 'post', '/bank-import/run');
	await page.goto('/review');
	await page.getByRole('tab', { name: /^Unassigned account/ }).click();
	const card = page.getByTestId('rq-fx').getByRole('listitem').filter({ hasText: 'CIUDAD DEMO' });
	await expect(card.getByRole('combobox').locator('option:checked')).toHaveText('Promerica 2222 USD · recommended');
	const create = card.getByRole('button', { name: 'Create movement' });
	await expect(create).toBeDisabled();
	await card.getByLabel('Amount charged in USD').fill('0,00');
	await expect(create).toBeDisabled();
	await card.getByLabel('Amount charged in USD').fill('97,30');
	await create.click();
	await expect(card).toHaveCount(0);
	const entries = (await get(page, '/entries?from=2024-05-01&to=2024-05-31')) as { amount: string; original_currency: string; account_id: string }[];
	expect(entries).toMatchObject([{ amount: '-97.3000', original_currency: 'GBP', account_id: usd.id }]);
});

test('gbp_mail_prefills_the_suggested_usd_amount_and_stays_editable', async ({ page }) => {
	await makeUser(page, uniq(`e2e-fx-sug-${test.info().project.name}@example.test`));
	const usd = (await api(page, 'post', '/accounts', { name: 'Promerica 2222 USD', type: 'card', currency: 'USD', initial_balance: '0' })) as { id: string };
	await api(page, 'put', '/bank-import/source', { address: 'titular+gbp@example.com', password: PASSWORD, book_from: '2000-01-01' });
	await api(page, 'post', '/bank-import/dry-run');
	await api(page, 'put', '/bank-import/account-map', { bank: 'Promerica', hint: 'card', digits: '2222', currency: 'USD', account_id: usd.id });
	await api(page, 'post', '/bank-import/activate');
	await api(page, 'post', '/bank-import/run');
	// The rates live in the server database (the BCCR job fills them); the queue answer carries what the server would suggest.
	await page.route('**/api/review/bank?tab=unmapped', async (route) => {
		const items = (await (await route.fetch()).json()) as { currency: string; suggestions: object[] }[];
		for (const i of items) if (i.currency === 'GBP') i.suggestions = [{ currency: 'USD', amount: '97.10', day: '14/05/24' }];
		await route.fulfill({ json: items });
	});
	await page.goto('/review');
	await page.getByRole('tab', { name: /^Unassigned account/ }).click();
	const card = page.getByTestId('rq-fx').getByRole('listitem').filter({ hasText: 'CIUDAD DEMO' });
	await expect(card.getByTestId('fx-suggestion')).toHaveText('Suggested with the BCCR rate of 14/05/24: $97.10');
	const amount = card.getByLabel('Amount charged in USD');
	await expect(amount).toHaveValue('97.10');
	await amount.fill('97,30');
	await expect(card.getByTestId('fx-suggestion')).toBeVisible();
	await card.getByRole('button', { name: 'Create movement' }).click();
	await expect(card).toHaveCount(0);
	const entries = (await get(page, '/entries?from=2024-05-01&to=2024-05-31')) as { amount: string }[];
	expect(entries).toMatchObject([{ amount: '-97.3000' }]);
});

test('unmapped_gbp_mail_can_create_a_usd_account_from_review', async ({ page }) => {
	await unmappedGbp(page, 'new');
	await page.goto('/review');
	await page.getByRole('tab', { name: /^Unassigned account/ }).click();
	const card = page.getByTestId('rq-fx').getByRole('listitem').filter({ hasText: 'CIUDAD DEMO' });
	const create = card.getByRole('button', { name: 'Create movement' });
	await card.getByLabel('Amount charged in USD').fill('97,30');
	await expect(create).toBeDisabled();
	await card.getByRole('combobox').selectOption({ label: 'Create new account' });
	await create.click();
	await expect(card).toHaveCount(0);
	const accounts = (await get(page, '/accounts')) as { id: string; name: string; currency: string }[];
	const made = accounts.find((a) => a.name === 'Promerica ····2222 USD');
	expect(made?.currency).toBe('USD');
	const entries = (await get(page, '/entries?from=2024-05-01&to=2024-05-31')) as { amount: string; currency: string; account_id: string }[];
	expect(entries).toMatchObject([{ amount: '-97.3000', currency: 'USD', account_id: made!.id }]);
});

test('ignored_mails_can_be_discarded_one_by_one_and_all_at_once', async ({ page }) => {
	await start(page, 'discard', { address: 'titular+extra@example.com' });
	await page.goto('/review');
	await page.getByRole('tab', { name: /^Ignored/ }).click();
	await page.getByRole('listitem').filter({ hasText: 'BAC · Verification code' }).getByRole('button', { name: 'Discard' }).click();
	await expect(page.getByRole('tab', { name: 'Ignored · 0' })).toBeVisible();
	// a rerun keeps it hidden
	await api(page, 'post', '/bank-import/run');
	await page.reload();
	await page.getByRole('tab', { name: /^Ignored/ }).click();
	await expect(page.getByRole('tab', { name: 'Ignored · 0' })).toBeVisible();
});

test('discard_all_asks_first_and_clears_the_tab', async ({ page }) => {
	await start(page, 'discardall', { address: 'titular+extra@example.com' });
	await page.goto('/review');
	await page.getByRole('tab', { name: /^Ignored/ }).click();
	page.once('dialog', (d) => d.dismiss());
	await page.getByRole('button', { name: 'Discard all' }).click();
	await expect(page.getByRole('tab', { name: 'Ignored · 1' })).toBeVisible();
	page.once('dialog', (d) => d.accept());
	await page.getByRole('button', { name: 'Discard all' }).click();
	await expect(page.getByRole('tab', { name: 'Ignored · 0' })).toBeVisible();
});

test('unassigned_group_shows_card_label_direction_and_the_full_mail_on_demand', async ({ page }) => {
	await start(page, 'full');
	await page.goto('/review');
	await page.getByRole('tab', { name: /^Unassigned account/ }).click();
	const group = page.getByRole('listitem').filter({ hasText: 'BAC · CRC' });
	await expect(group.getByTestId('instrument')).toHaveText('AMEX');
	await expect(group).toContainText('card network printed in bank emails can be wrong');
	await expect(group).toContainText('· Expense');
	// the amount is formatted, never the raw 4-decimal string
	await expect(group).not.toContainText('.0000');
	await group.getByRole('button', { name: 'View full email' }).click();
	await expect(group.getByTestId('full-mail')).toContainText('COMERCIO PRUEBA 1');
	await expect(group.getByTestId('full-mail')).toContainText('not saved anywhere');
	await group.getByRole('button', { name: 'Hide email' }).click();
	await expect(group.getByTestId('full-mail')).toHaveCount(0);
});

test('waiting_mails_before_the_start_date_are_reference_only_and_assign_says_what_happened', async ({ page }) => {
	await start(page, 'cutoff');
	// the BAC mail is of 9 Nov 2023, the Promerica one of 13 Nov
	await api(page, 'put', '/bank-import/source', { address: 'titular@example.com', book_from: '2023-11-12' });
	await page.goto('/review');
	await page.getByRole('tab', { name: /^Unassigned account/ }).click();
	await expect(page.getByRole('listitem').filter({ hasText: 'BAC · CRC' }).filter({ hasText: 'Card' })).toHaveCount(0);
	const before = page.getByTestId('rq-before');
	await expect(before).toContainText('Before the start date (12/11/23)');
	await before.locator('summary').click();
	await expect(before).toContainText('COMERCIO PRUEBA 1');
	const group = page.getByRole('listitem').filter({ hasText: 'Promerica' }).first();
	await group.getByRole('button', { name: 'Assign account' }).click();
	const dialog = page.getByRole('dialog', { name: /Assign account/ });
	await dialog.getByLabel('Account').selectOption({ label: 'Visa colones' });
	await dialog.getByRole('button', { name: 'Assign', exact: true }).click();
	await expect(dialog).toBeHidden();
	await expect(page.getByTestId('rq-notice')).toContainText(/Account assigned\. 1 movements created/);
});

test('badge_counts_the_bank_tabs_and_not_the_ignored_one', async ({ page }) => {
	// Nothing is mapped: the mails wait in the bank tabs and no entry is booked, so To review is 0.
	await start(page, 'badge', { address: 'titular+extra@example.com' });
	await page.goto('/review');
	const n = async (name: RegExp) => Number(((await page.getByRole('tab', { name }).textContent()) ?? '').split('·')[1]);
	await expect(page.getByRole('tab', { name: 'To review · 0' })).toBeVisible();
	const actionable = (await n(/^Not understood/)) + (await n(/^Unassigned account/)) + (await n(/^To decide/));
	expect(actionable).toBeGreaterThan(0);
	expect(await n(/^Ignored/)).toBeGreaterThan(0); // present, and left out of the badge
	// the sidebar is a drawer on a phone
	if (mobile()) await page.getByRole('button', { name: 'Open menu' }).click();
	await expect(page.getByRole('navigation', { name: 'Primary' }).getByRole('link', { name: /Review/ })).toHaveText(new RegExp(`Review\\s*${actionable}$`));
	await expect(page.getByTestId('review-elsewhere')).toHaveCount(0);
});
