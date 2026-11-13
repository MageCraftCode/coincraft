import { expect, test, type Page } from '@playwright/test';
import { ADMIN, PW, makeUser, signIn, uniq } from './helpers';

// Asistente IA. The mailbox is the fake one (cargo feature `e2e-fake-mail`): the unsupported bank bncr.fi.cr has
// six purchase mails, a code mail and a statement (a `+changed` address gets the bank's new layout). The LLM is
// e2e/mock-llm.mjs on :18098, the admin's "own endpoint": no real model and no real mail server is ever reached, so no
// test here clicks "Test" or "Send" with an Anthropic/OpenAI key. SHOTS_DIR=<dir> also saves a screenshot per state.
const MAIL_PASSWORD = 'e2e fake app password';
const ENDPOINT = { base_url: 'http://127.0.0.1:18098/v1', model: 'e2e-model' };
// The invented personal data of the fake bank's mails (built here so no card or address sits in the source).
const SECRETS = { card: '4111' + ' 1111'.repeat(3), iban: 'CR' + '0501520200' + '1026284066', email: `juan.mora${'@'}correo-ejemplo.test` };
const DIR = process.env.SHOTS_DIR;
const project = () => test.info().project.name;
const origin = () => ({ origin: new URL(test.info().project.use.baseURL!).origin });
const api = async (page: Page, method: 'get' | 'post' | 'put' | 'patch', path: string, data?: object) => {
	const res = await page.request[method](`/api${path}`, { data, headers: origin() });
	expect(res.ok(), `${path}: ${await res.text()}`).toBe(true);
	return res.json();
};
const PATTERN = (domain: string) => ({ domain, subject_regex: '(?i)^compra aprobada', money_format: 'us', kind: 'expense', ignore_reason: null, fields: { amount: { label: 'Monto' }, currency: { fixed: 'CRC' }, date: { regex: 'Fecha: (\\S+)' }, time: null, merchant: { label: 'Comercio' }, hint: null } });

/** Screenshot of the current state in both themes (only when SHOTS_DIR is set). */
async function shot(page: Page, name: string) {
	if (!DIR) return;
	await page.waitForTimeout(250);
	for (const theme of ['dark', 'light']) {
		await page.evaluate((t) => document.documentElement.classList.toggle('dark', t === 'dark'), theme);
		await page.screenshot({ path: `${DIR}/${name}-${project()}-${theme}.png`, fullPage: true });
	}
	await page.evaluate(() => document.documentElement.classList.add('dark'));
}

/** The admin's endpoint is instance-wide: every test sets the same value, none removes it. Done from a separate context so the page keeps its own session. */
async function ensureEndpoint(browser: import('@playwright/test').Browser) {
	const ctx = await browser.newContext({ baseURL: test.info().project.use.baseURL });
	const login = await ctx.request.post('/api/auth/login', { data: { email: ADMIN, password: PW }, headers: origin() });
	expect(login.ok(), await login.text()).toBe(true);
	const put = await ctx.request.put('/api/admin/llm-endpoint', { data: ENDPOINT, headers: origin() });
	expect(put.ok(), await put.text()).toBe(true);
	await ctx.close();
}

async function connectMailbox(page: Page, tag: string, lang: 'en' | 'es' = 'es') {
	await makeUser(page, uniq(`e2e-ai-${tag}-${project()}@example.test`), lang);
	await api(page, 'put', '/bank-import/source', { address: 'titular.prueba@example.com', password: MAIL_PASSWORD });
}

test('assistant_tab_key_provider_and_admin_endpoint_read_only', async ({ page, browser }) => {
	await ensureEndpoint(browser);
	await makeUser(page, uniq(`e2e-ai-tab-${project()}@example.test`), 'en');
	await page.goto('/settings?tab=assistant');
	await expect(page.getByRole('heading', { name: 'AI assistant' })).toBeVisible();
	await expect(page.getByText('The most private option: a local model')).toBeVisible();
	await expect(page.getByText('What about my Claude Pro/Max or ChatGPT Plus subscription?')).toBeVisible();
	// the admin's endpoint is already set (default for everyone) and cannot be edited here
	await expect(page.getByTestId('ai-active')).toHaveText('In use now: Administrator endpoint');
	await expect(page.getByRole('button', { name: 'Save', exact: true })).toBeDisabled();
	await shot(page, 'ai-01-default');

	// own key: write-only, saved line with the backend's date, never echoed back
	await page.getByRole('radio', { name: /Anthropic/ }).check();
	await shot(page, 'ai-01-anthropic');
	await page.getByLabel('API key', { exact: true }).fill('sk-ant-e2e-not-a-real-key');
	await page.getByRole('button', { name: 'Save', exact: true }).click();
	await expect(page.getByTestId('ai-key-saved')).toContainText(/saved · updated \d\d\/\d\d\/\d\d/);
	await expect(page.getByLabel('API key', { exact: true })).toHaveValue('');
	await expect(page.getByTestId('ai-active')).toHaveText('In use now: Anthropic (Claude)');
	expect(JSON.stringify(await api(page, 'get', '/me/llm'))).not.toContain('sk-ant');
	// the model is optional and changes without typing the key again
	await page.getByLabel('Model (optional)').fill('claude-e2e-1');
	const saveModel = page.waitForResponse((r) => r.url().endsWith('/api/me/llm') && r.request().method() === 'PUT' && r.ok());
	await page.getByRole('button', { name: 'Save', exact: true }).click();
	await saveModel;
	expect((await api(page, 'get', '/me/llm')).model).toBe('claude-e2e-1');
	await page.getByLabel('Model (optional)').fill('');
	await page.getByRole('button', { name: 'Save', exact: true }).click();
	await expect.poll(async () => (await api(page, 'get', '/me/llm')).model).toBeNull();
	await shot(page, 'ai-02-key-saved');
	// deleting the key falls back to the admin's endpoint
	await page.getByRole('button', { name: 'Delete key' }).click();
	await expect(page.getByTestId('ai-key-saved')).toHaveCount(0);
	await expect(page.getByTestId('ai-active')).toHaveText('In use now: Administrator endpoint');
	await page.getByRole('radio', { name: /Anthropic/ }).check();
	await page.getByLabel('API key', { exact: true }).fill('sk-ant-e2e-not-a-real-key');
	await page.getByRole('button', { name: 'Save', exact: true }).click();
	await expect(page.getByTestId('ai-key-saved')).toBeVisible();

	// the holder's name setting: saved, shown back
	await page.getByLabel('Your name as it appears in bank emails').fill('JOHN DOE, J. DOE');
	const put = page.waitForResponse((r) => r.url().endsWith('/api/me/llm/names') && r.ok());
	await page.getByRole('button', { name: 'Save name' }).click();
	await put;
	expect((await api(page, 'get', '/me/llm')).holder_names).toBe('JOHN DOE, J. DOE');

	// non-admin: the endpoint option is read-only text, with no link to administration
	await page.getByRole('radio', { name: /Administrator endpoint/ }).check();
	const box = page.getByTestId('ai-endpoint');
	await expect(box).toContainText('Configured by the administrator');
	await expect(box).toContainText('Model: e2e-model');
	await expect(box.getByRole('textbox')).toHaveCount(0);
	await expect(box.getByRole('link')).toHaveCount(0);
	await shot(page, 'ai-03-endpoint-readonly');
	await page.getByRole('button', { name: 'Save', exact: true }).click();
	await expect(page.getByTestId('ai-active')).toHaveText('In use now: Administrator endpoint');
	// the fake endpoint answers the test question
	await page.getByRole('button', { name: 'Test' }).click();
	await expect(page.getByRole('status').filter({ hasText: 'Connection works' })).toBeVisible();
	await shot(page, 'ai-04-test-ok');

	// failure text (the provider's 401)
	await page.route('**/api/me/llm/test', (r) => r.fulfill({ json: { ok: false, code: 'llm_auth' } }));
	await page.getByRole('button', { name: 'Test' }).click();
	await expect(page.getByRole('alert')).toContainText('The provider rejected the key.');
	await shot(page, 'ai-05-test-fail');
	await page.unroute('**/api/me/llm/test');

	// "not configured" for a non-admin (admin endpoint absent): same read-only box
	await page.route('**/api/me/llm', (r) => r.fulfill({ json: { provider: null, set: false, updated_at: null, endpoint_configured: false, endpoint_model: null, active: null, holder_names: '' } }));
	await page.reload();
	await page.getByRole('radio', { name: /Administrator endpoint/ }).check();
	await expect(page.getByTestId('ai-endpoint')).toContainText('Not configured');
	await expect(page.getByTestId('ai-active')).toHaveText('In use now: nothing yet');
	await shot(page, 'ai-06-endpoint-none');
});

test('admin_configures_the_endpoint_and_shares_a_pattern', async ({ page, browser }) => {
	// a non-admin user saves a private pattern for a fake bank of their own (per project: the shared one is global)
	const domain = project() === 'mobile' ? 'bancobcr.com' : 'bancopopular.fi.cr';
	await connectMailbox(page, 'share', 'es');
	const user = (await api(page, 'get', '/me')).email as string;
	const saved = await api(page, 'post', '/bank-import/patterns', { pattern: PATTERN(domain) });
	expect(saved).toMatchObject({ shared: false, mine: true });

	// the admin sees it with its creator, still private, and shares it
	const admin = await browser.newContext({ baseURL: test.info().project.use.baseURL, viewport: test.info().project.use.viewport, locale: 'en-US' });
	const ap = await admin.newPage();
	await signIn(ap);
	await ap.goto('/settings?tab=admin');
	const ep = ap.getByTestId('admin-endpoint');
	await ep.getByLabel('Endpoint URL').fill(ENDPOINT.base_url);
	await ep.getByLabel('Model').fill(ENDPOINT.model);
	await ep.getByRole('button', { name: 'Save endpoint' }).click();
	await expect(ep.getByRole('status').filter({ hasText: 'Saved' })).toBeVisible();
	await ep.getByRole('button', { name: 'Test endpoint' }).click();
	await expect(ep.getByRole('status').filter({ hasText: 'Connection works' })).toBeVisible();
	await ap.evaluate(() => document.documentElement.classList.add('dark'));
	await ep.scrollIntoViewIfNeeded();
	await shot(ap, 'ai-07-admin-endpoint');
	const row = ap.getByTestId('pattern-row').filter({ hasText: domain }).filter({ hasText: user });
	await expect(row).toContainText('Private');
	await shot(ap, 'ai-08-admin-patterns');
	await row.getByRole('button', { name: `Share the ${domain} pattern with everyone` }).click();
	await expect(row).toContainText('Shared');
	await row.getByRole('button', { name: `Disable the ${domain} pattern` }).click();
	await expect(row).toContainText('Disabled');
	await row.getByRole('button', { name: `Enable the ${domain} pattern` }).click();
	await expect(row).not.toContainText('Disabled');
	await shot(ap, 'ai-09-admin-shared');

	// another user now reads it (shared), a plain user cannot change it
	const other = await browser.newContext({ baseURL: test.info().project.use.baseURL });
	const op = await other.newPage();
	await makeUser(op, uniq(`e2e-ai-other-${project()}@example.test`));
	const list = (await (await op.request.get('/api/bank-import/patterns')).json()) as { domain: string; shared: boolean; creator: string | null }[];
	expect(list.filter((p) => p.domain === domain)).toMatchObject([{ shared: true, creator: null }]);
	const res = await op.request.patch(`/api/bank-import/patterns/${saved.id}`, { data: { disabled: true }, headers: origin() });
	expect(res.status()).toBe(403);
	// the creator's own page: not an admin, so the endpoint form is not even reachable
	await page.goto('/settings?tab=general');
	await expect(page.getByRole('tab', { name: 'Administración' })).toHaveCount(0);
	// leave nothing shared behind for the next run (shared patterns outlive their creator)
	// a shared pattern asks first: cancelling keeps it
	let asked = '';
	ap.once('dialog', (d) => void d.dismiss().then(() => (asked = d.message())));
	await row.getByRole('button', { name: `Delete the ${domain} pattern` }).click();
	await expect.poll(() => asked).toContain(domain);
	await expect(row).toBeVisible();
	ap.once('dialog', (d) => void d.accept());
	await row.getByRole('button', { name: `Delete the ${domain} pattern` }).click();
	await expect(row).toHaveCount(0);
	await admin.close();
	await other.close();
});

test('add_a_bank_end_to_end_then_the_format_changes_and_it_is_regenerated', async ({ page, browser }) => {
	await ensureEndpoint(browser);
	await makeUser(page, uniq(`e2e-ai-flow-${project()}@example.test`), 'es');
	await api(page, 'post', '/accounts', { name: 'Visa colones', type: 'card', currency: 'CRC', initial_balance: '0' });
	// the assistant is the admin's endpoint (default); the key tab is not needed
	await page.goto('/settings?tab=bank-import');
	await page.getByRole('checkbox', { name: /Entiendo/ }).check();
	await page.getByRole('button', { name: 'Continuar' }).click();
	await page.getByLabel('Dirección de correo').fill('titular.prueba@example.com');
	await page.getByRole('textbox', { name: 'Contraseña de aplicación' }).fill(MAIL_PASSWORD);
	await page.getByRole('button', { name: 'Probar conexión' }).click();
	await page.getByRole('button', { name: 'Continuar' }).click();
	await expect(page.getByRole('heading', { name: 'Bancos encontrados' })).toBeVisible();
	await shot(page, 'flow-00-banks');

	// 1. samples: 2 or 3 of the same kind
	await page.getByRole('button', { name: 'Agregar soporte para este banco' }).click();
	const list = page.getByRole('list', { name: 'Elige correos de muestra' });
	await expect(list.getByRole('listitem')).toHaveCount(8);
	await expect(page.getByRole('button', { name: 'Anonimizar y revisar' })).toBeDisabled();
	await shot(page, 'flow-01-samples-empty');
	const boxes = list.getByRole('checkbox');
	await boxes.nth(0).check();
	await expect(page.getByRole('button', { name: 'Anonimizar y revisar' })).toBeDisabled(); // 1 is not enough
	await boxes.nth(1).check();
	await boxes.nth(2).check();
	await expect(boxes.nth(3)).toBeDisabled(); // 3 is the maximum
	await shot(page, 'flow-02-samples');
	await boxes.nth(2).uncheck();
	await page.getByRole('button', { name: 'Anonimizar y revisar' }).click();

	// 2. review: the text as it would be sent, words to decide, nothing goes out until every one is decided
	await expect(page.getByRole('heading', { name: 'Esto es lo que se enviará' })).toBeVisible();
	const text = page.getByTestId('flow-sample').first();
	await expect(text).toContainText('Estimado John Doe Smith');
	await expect(page.getByRole('button', { name: 'Enviar al asistente' })).toBeDisabled();
	await expect(page.getByText('Decide todas las palabras primero')).toBeVisible();
	await shot(page, 'flow-03-review-undecided');
	await page.getByRole('group', { name: 'Decisión para «Estimado John Doe Smith»' }).getByText('Ocultar').click();
	await page.getByRole('group', { name: 'Decisión para «Tienda Ejemplo Uno»' }).getByText('No es personal').click();
	await expect(page.getByRole('button', { name: 'Enviar al asistente' })).toBeDisabled(); // decided but not applied yet
	await page.getByRole('button', { name: 'Aplicar decisiones' }).click();
	await expect(text).not.toContainText('John Doe Smith');
	await expect(text).toContainText('Tienda Ejemplo Uno');
	await expect(text.locator('mark').first()).toBeVisible(); // replaced values are highlighted
	await expect(page.getByTestId('flow-provider')).toHaveText('Destino del envío: Endpoint del administrador');
	await expect(page.getByRole('button', { name: 'Enviar al asistente' })).toBeEnabled();
	await shot(page, 'flow-04-review-decided');

	// 3. generate + 4. result: counts and coverage over every mail of that sender, with a preview
	await page.getByRole('button', { name: 'Enviar al asistente' }).click();
	await expect(page.getByTestId('flow-counts')).toContainText('6leídos', { timeout: 15_000 });
	await expect(page.getByTestId('flow-counts')).toContainText('0fallaron');
	await expect(page.getByTestId('flow-counts')).toContainText('2no coinciden');
	await expect(page.getByTestId('flow-coverage')).toContainText('Cobertura 100 % (6 de 6)');
	await expect(page.getByTestId('flow-summary')).toContainText('Gasto');
	await expect(page.getByTestId('flow-summary')).toContainText('monto: «Monto»');
	await expect(page.getByRole('list', { name: 'Vista previa' }).getByRole('listitem')).toHaveCount(4);
	await expect(page.getByRole('list', { name: 'Vista previa' })).toContainText('Tienda Ejemplo Uno');
	// what reached the "provider": the anonymized text only, none of the invented card, account, e-mail or name
	const sent = (await (await page.request.get('http://127.0.0.1:18098/__log')).json()) as string[];
	expect(sent.length).toBeGreaterThan(0);
	for (const secret of [SECRETS.card, SECRETS.card.replaceAll(' ', ''), SECRETS.iban, SECRETS.email, 'juan.mora', 'John Doe']) for (const m of sent) expect(m).not.toContain(secret);
	await shot(page, 'flow-06-result');
	await page.getByRole('button', { name: /Ver los 8 correos/ }).click();
	await expect(page.getByRole('list', { name: 'Vista previa' }).getByRole('listitem')).toHaveCount(8);
	await shot(page, 'flow-07-result-all');

	// saved: a non-admin's pattern is private
	await page.getByRole('button', { name: 'Guardar patrón' }).click();
	await expect(page.getByTestId('flow-done')).toHaveText('Banco Nacional ya está soportado');
	await expect(page.getByTestId('flow-done-scope')).toContainText('Por ahora solo lo usas tú');
	await shot(page, 'flow-08-saved');
	const mine = (await api(page, 'get', '/bank-import/patterns')) as { domain: string; shared: boolean; id: string }[];
	expect(mine).toMatchObject([{ domain: 'bncr.fi.cr', shared: false }]);
	await page.getByRole('button', { name: 'Continuar', exact: true }).click();
	await expect(page.getByRole('heading', { name: 'Bancos encontrados' })).toBeVisible();

	// the next import reads that bank's mail with the saved pattern (before, its mail was never even fetched)
	await api(page, 'post', '/bank-import/dry-run');
	await api(page, 'put', '/bank-import/source', { address: 'titular.prueba@example.com', book_from: '2000-01-01' });
	await api(page, 'post', '/bank-import/activate');
	await api(page, 'post', '/bank-import/run');
	const src = await api(page, 'get', '/bank-import/source');
	const waiting = (await api(page, 'get', '/review/bank?tab=unmapped')) as { bank: string | null }[];
	expect(waiting.filter((w) => w.bank === 'bncr.fi.cr')).toHaveLength(6);
	expect(src.counts.unparsed).toBe(2); // the code mail and the statement: no pattern claims them

	// the bank changes its layout: the old pattern claims the subject but finds no "Monto" any more
	await api(page, 'put', '/bank-import/source', { address: 'titular.prueba+changed@example.com' });
	await api(page, 'post', '/bank-import/run');
	await page.goto('/review');
	await page.getByRole('tab', { name: /Sin interpretar/ }).click();
	const card = page.getByTestId('rq-format');
	await expect(card).toContainText('El formato de este banco cambió');
	await expect(card).toContainText('Los últimos 6 correos ya no se pueden leer');
	await shot(page, 'rq-01-format-changed');
	// "Ver los 6 correos" narrows the list to the mails that pattern could not read; the side panel (desktop) explains regenerating
	const unparsedList = page.getByTestId('rq-unparsed').getByRole('listitem');
	await expect(unparsedList).toHaveCount(8);
	await card.getByRole('button', { name: 'Ver los 6 correos' }).click();
	await expect(unparsedList).toHaveCount(6);
	await card.getByRole('button', { name: 'Mostrar todos los correos sin interpretar' }).click();
	await expect(unparsedList).toHaveCount(8);
	if (test.info().project.name === 'desktop') {
		const panel = page.getByTestId('rq-panel');
		await expect(panel).toContainText('Se usará');
		await expect(panel.getByRole('link', { name: 'Regenerar' })).toBeVisible();
		await expect(panel.getByRole('button', { name: 'Desactivar este patrón' })).toBeVisible();
	}
	// without an assistant the button is disabled and points at the key tab
	await page.route('**/api/me/llm', (r) => r.fulfill({ json: { provider: null, set: false, updated_at: null, endpoint_configured: false, endpoint_model: null, active: null, holder_names: '' } }));
	await page.reload();
	await page.getByRole('tab', { name: /Sin interpretar/ }).click();
	await expect(card.getByText('Regenerar', { exact: true })).toHaveAttribute('aria-disabled', 'true');
	await expect(card.getByRole('link', { name: 'Configurar Asistente IA' })).toBeVisible();
	await shot(page, 'rq-02-format-changed-no-assistant');
	await page.unroute('**/api/me/llm');
	await page.reload();
	await page.getByRole('tab', { name: /Sin interpretar/ }).click();

	// regenerate: the same flow, picking samples of the new layout; saving replaces the old pattern in place
	await card.getByRole('link', { name: 'Regenerar' }).click();
	await expect(page.getByRole('heading', { name: 'Elige correos de muestra' })).toBeVisible();
	await page.getByRole('list', { name: 'Elige correos de muestra' }).getByRole('checkbox').nth(0).check();
	await page.getByRole('list', { name: 'Elige correos de muestra' }).getByRole('checkbox').nth(1).check();
	await page.getByRole('button', { name: 'Anonimizar y revisar' }).click();
	await page.getByRole('group', { name: 'Decisión para «Estimado John Doe Smith»' }).getByText('Ocultar').click();
	await page.getByRole('group', { name: 'Decisión para «Tienda Ejemplo Uno»' }).getByText('No es personal').click();
	await page.getByRole('button', { name: 'Aplicar decisiones' }).click();
	await page.getByRole('button', { name: 'Enviar al asistente' }).click();
	await expect(page.getByTestId('flow-coverage')).toContainText('Cobertura 100 % (6 de 6)', { timeout: 15_000 });
	await expect(page.getByTestId('flow-summary')).toContainText('monto: «Total»');
	await expect(page.getByText('Esto reemplaza al patrón anterior')).toBeVisible();
	await shot(page, 'rq-03-regenerate-result');
	await page.getByRole('button', { name: 'Guardar patrón' }).click();
	await expect(page.getByTestId('flow-done')).toBeVisible();
	await page.getByRole('button', { name: 'Continuar', exact: true }).click();
	await expect(page).toHaveURL(/\/review$/);
	const after = (await api(page, 'get', '/bank-import/patterns')) as { id: string; failing: number }[];
	expect(after).toMatchObject([{ id: mine[0].id }]); // replaced in place, not duplicated
	// the unreadable mails are read again with the new pattern at the next run, and the card is gone
	await api(page, 'post', '/bank-import/run');
	expect(((await api(page, 'get', '/bank-import/patterns')) as { failing: number }[])[0].failing).toBe(0);
	await page.reload();
	await page.getByRole('tab', { name: /Sin interpretar/ }).click();
	await expect(page.getByTestId('rq-format')).toHaveCount(0);
});

test('error_states_of_the_flow', async ({ page, browser }) => {
	await ensureEndpoint(browser);
	await connectMailbox(page, 'errors');
	await page.goto('/settings?tab=bank-import&add=bncr.fi.cr');
	const boxes = page.getByRole('list', { name: 'Elige correos de muestra' }).getByRole('checkbox');
	await boxes.nth(0).check();
	await boxes.nth(1).check();

	// personal digits left: blocked with the reason, whatever the user decides
	await page.route('**/api/bank-import/patterns/anonymize', async (r) => {
		const res = await r.fetch();
		const body = await res.json();
		body.samples[0].digit_runs = 1;
		body.samples[0].candidates = [];
		body.clean = false;
		await r.fulfill({ response: res, json: body });
	});
	await page.getByRole('button', { name: 'Anonimizar y revisar' }).click();
	await expect(page.getByText('No se puede enviar: quedan datos personales')).toBeVisible();
	await expect(page.getByRole('button', { name: 'Enviar al asistente' })).toBeDisabled();
	await shot(page, 'flow-05-review-residual');
	await page.unroute('**/api/bank-import/patterns/anonymize');
	await page.getByRole('button', { name: 'Elegir otras muestras' }).click();
	await expect(page.getByRole('heading', { name: 'Elige correos de muestra' })).toBeVisible();
	await page.getByRole('button', { name: 'Anonimizar y revisar' }).click();
	await page.getByRole('group', { name: 'Decisión para «Estimado John Doe Smith»' }).getByText('Ocultar').click();
	await page.getByRole('group', { name: 'Decisión para «Tienda Ejemplo Uno»' }).getByText('Ocultar').click();
	await page.getByRole('button', { name: 'Aplicar decisiones' }).click();

	// the assistant returns something unusable
	// while it works: the three stages (held for a moment so the state can be seen)
	await page.route('**/api/bank-import/patterns/generate', async (r) => {
		await new Promise((f) => setTimeout(f, 1500));
		await r.fulfill({ status: 422, json: { code: 'pattern_invalid', message: 'x' } });
	});
	await page.getByRole('button', { name: 'Enviar al asistente' }).click();
	await expect(page.getByRole('heading', { name: 'El asistente está leyendo las muestras' })).toBeVisible();
	await shot(page, 'flow-05b-generating');
	await expect(page.getByRole('heading', { name: 'El asistente no dio un patrón utilizable' })).toBeVisible();
	await page.unroute('**/api/bank-import/patterns/generate');
	await page.getByRole('button', { name: 'Elegir otras muestras' }).click();
	await page.getByRole('button', { name: 'Anonimizar y revisar' }).click();
	await page.getByRole('group', { name: 'Decisión para «Estimado John Doe Smith»' }).getByText('Ocultar').click();
	await page.getByRole('group', { name: 'Decisión para «Tienda Ejemplo Uno»' }).getByText('Ocultar').click();
	await page.getByRole('button', { name: 'Aplicar decisiones' }).click();
	await page.route('**/api/bank-import/patterns/generate', (r) => r.fulfill({ status: 422, json: { code: 'pattern_invalid', message: 'x' } }));
	await page.getByRole('button', { name: 'Enviar al asistente' }).click();
	await expect(page.getByRole('heading', { name: 'El asistente no dio un patrón utilizable' })).toBeVisible();
	await expect(page.getByRole('alert')).toContainText('no es válido o contiene datos personales');
	await shot(page, 'flow-09-invalid');
	await page.unroute('**/api/bank-import/patterns/generate');

	// a provider failure
	await page.route('**/api/bank-import/patterns/generate', (r) => r.fulfill({ status: 502, json: { code: 'llm_timeout', message: 'x' } }));
	await page.getByRole('button', { name: 'Reintentar' }).click();
	await expect(page.getByRole('alert')).toContainText('tardó demasiado');
	await shot(page, 'flow-10-timeout');
	await page.unroute('**/api/bank-import/patterns/generate');

	// low coverage: cannot be saved, with the reason; retry and other samples stay available
	await page.route('**/api/bank-import/patterns/validate', async (r) => {
		const res = await r.fetch();
		const body = await res.json();
		await r.fulfill({ response: res, json: { ...body, read: 2, failed: 4, not_matched: 2, coverage_pct: 33, can_save: false } });
	});
	await page.getByRole('button', { name: 'Reintentar' }).click();
	await expect(page.getByText('Cobertura baja: 33 % (mínimo 90 %)')).toBeVisible({ timeout: 15_000 });
	await expect(page.getByRole('button', { name: 'Guardar patrón' })).toBeDisabled();
	await expect(page.getByRole('button', { name: 'Reintentar' })).toBeVisible();
	await shot(page, 'flow-11-low-coverage');
});
