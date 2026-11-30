import { expect, test, type Locator, type Page, type TestInfo } from '@playwright/test';
import { isValidLocal, localLabel, shortcutValue } from '../src/lib/reminder';
import { crToday, makeUser, uniq } from './helpers';

const origin = (info: TestInfo) => new URL(info.project.use.baseURL!).origin;
const plusDays = (days: number) => {
	const date = new Date(`${crToday()}T00:00:00Z`);
	date.setUTCDate(date.getUTCDate() + days);
	return date.toISOString().slice(0, 10);
};
async function post(page: Page, info: TestInfo, path: string, data: object) {
	const response = await page.request.post(path, { data, headers: { origin: origin(info) } });
	expect(response.ok(), await response.text()).toBe(true);
	return response.json();
}
async function setup(page: Page, info: TestInfo, name: string) {
	await makeUser(page, uniq(`e2e-reminder-${name}-${info.project.name}@example.test`), 'es');
	const account = (await post(page, info, '/api/accounts', { name: 'E2E reminder', currency: 'CRC', type: 'bank', initial_balance: '0' })) as { id: string };
	const category = (await post(page, info, '/api/categories', { name: 'E2E categoría', kind: 'expense' })) as { id: string };
	return { account, category };
}
// The list shows the current month: near a month end the future entries these tests seed fall in the next one.
async function openList(page: Page, entryDay: string) {
	await page.addInitScript((month) => localStorage.setItem('pw.period', JSON.stringify({ month, from: null, to: null })), entryDay.slice(0, 7));
	await page.goto('/expenses');
}
async function form(page: Page) {
	await page.goto('/expenses');
	await page.getByRole('button', { name: 'Nuevo movimiento' }).click();
	const dialog = page.getByRole('dialog', { name: 'Nuevo gasto' });
	await expect(dialog).toBeVisible();
	await typeAmount(dialog, '1');
	await dialog.getByRole('button', { name: 'Mostrar más' }).click();
	return dialog;
}
async function typeAmount(scope: Locator, amount: string) {
	const keypad = scope.getByRole('group', { name: /^(Numeric keypad|Teclado numérico)$/ });
	for (const digit of amount) await keypad.getByRole('button', { name: digit }).click();
}
const reminder = (dialog: Locator) => dialog.getByRole('button', { name: /recordatorio/i });
const save = (dialog: Locator) => dialog.getByRole('button', { name: /^(Guardar|Guardar gasto)$/ });
// The radios are sr-only: a click lands on the label that wraps them, as it does for a user.
const option = (sheet: Locator, name: string) => sheet.locator('label').filter({ has: sheet.page().getByRole('radio', { name }) });
const category = (dialog: Locator) => dialog.getByRole('radio', { name: 'E2E categoría' }).click();
async function choose(dialog: Locator, name: string) {
	await reminder(dialog).click();
	const sheet = dialog.getByRole('dialog', { name: 'Recordatorio' });
	await option(sheet, name).click();
	await sheet.getByRole('button', { name: 'Listo' }).click();
}

test('at_entry_time', async ({ page }, info) => {
	await setup(page, info, 'at');
	const dialog = await form(page);
	await dialog.getByLabel('Fecha').fill(plusDays(1));
	await dialog.getByLabel('Hora').fill('08:00');
	await category(dialog);
	await choose(dialog, 'A la hora del movimiento');
	await save(dialog).click();
	await expect(dialog).toHaveCount(0);
	await openList(page, plusDays(1));
	await page.getByRole('button', { name: /E2E categoría/ }).click();
	const edit = page.getByRole('dialog', { name: 'Editar movimiento' });
	await edit.getByRole('button', { name: 'Mostrar más' }).click();
	await expect(edit.getByText(`Recordarme ${localLabel(`${plusDays(1)}T08:00`)}`)).toBeVisible();
});

test('day_before', async ({ page }, info) => {
	await setup(page, info, 'day-before');
	const dialog = await form(page);
	await dialog.getByLabel('Fecha').fill(plusDays(3));
	await dialog.getByLabel('Hora').fill('08:00');
	await choose(dialog, '1 día antes');
	await expect(dialog.getByText(`Recordarme ${localLabel(`${plusDays(2)}T08:00`)}`)).toBeVisible();
});

test('custom_past_error', async ({ page }, info) => {
	await setup(page, info, 'past');
	const dialog = await form(page);
	await reminder(dialog).click();
	const sheet = dialog.getByRole('dialog', { name: 'Recordatorio' });
	await option(sheet, 'Personalizado').click();
	await sheet.getByLabel('Fecha (dd/MM/aa)').fill('01/01/20');
	await sheet.getByLabel('Hora (24 h)').fill('08:00');
	await expect(sheet.getByRole('alert')).toBeVisible();
	await expect(sheet.getByRole('button', { name: 'Listo' })).toBeDisabled();
});

test('past_entry_custom_allowed', async ({ page }, info) => {
	await setup(page, info, 'old');
	const dialog = await form(page);
	await dialog.getByLabel('Fecha').fill('2026-10-27');
	await dialog.getByLabel('Hora').fill('08:00');
	await reminder(dialog).click();
	const sheet = dialog.getByRole('dialog', { name: 'Recordatorio' });
	await expect(sheet.getByText(/Ya pasó \(27\/10\/26 08:00\)/)).toBeVisible();
	await option(sheet, 'Personalizado').click();
	await sheet.getByLabel('Fecha (dd/MM/aa)').fill(plusDays(1).slice(8) + '/' + plusDays(1).slice(5, 7) + '/' + plusDays(1).slice(2, 4));
	await sheet.getByLabel('Hora (24 h)').fill('08:00');
	await expect(sheet.getByRole('button', { name: 'Listo' })).toBeEnabled();
	await sheet.getByRole('button', { name: 'Listo' }).click();
	await save(dialog).click();
	await expect(dialog).toHaveCount(0);
});

test('clear_reminder', async ({ page }, info) => {
	const { account, category } = await setup(page, info, 'clear');
	const entry = (await post(page, info, '/api/entries', { kind: 'expense', amount: '1', account_id: account.id, category_id: category.id, occurred_at: `${plusDays(2)}T08:00`, remind_at: `${plusDays(1)}T08:00`, idempotency_key: crypto.randomUUID() })) as { id: string };
	await openList(page, plusDays(2));
	await page.getByRole('button', { name: /E2E categoría/ }).click();
	const dialog = page.getByRole('dialog', { name: 'Editar movimiento' });
	await dialog.getByRole('button', { name: 'Mostrar más' }).click();
	const cleared = page.waitForRequest((request) => request.method() === 'PATCH' && request.url().endsWith(`/api/entries/${entry.id}`) && request.postDataJSON().remind_at === null);
	await dialog.getByRole('button', { name: 'Quitar recordatorio' }).click();
	await cleared;
	await expect(dialog.getByRole('button', { name: 'Sin recordatorio' })).toBeVisible();
});

test('footnote_no_channels', async ({ page }, info) => {
	await setup(page, info, 'channels');
	const dialog = await form(page);
	await reminder(dialog).click();
	const sheet = dialog.getByRole('dialog', { name: 'Recordatorio' });
	await expect(sheet.getByText(/solo aparecerá en la app/)).toBeVisible();
	await expect(sheet.getByRole('link', { name: 'Configurar canales' })).toHaveAttribute('href', '/settings?tab=notifications');
});

test('footnote_channel_ok', async ({ page }, info) => {
	await setup(page, info, 'channel-ok');
	const secret = await page.request.put('/api/me/secrets/smtp_password', { data: { value: 'app-password' }, headers: { origin: origin(info) } });
	expect(secret.ok(), await secret.text()).toBe(true);
	const channel = await page.request.put('/api/me/channels/email', { data: { enabled: true, config: { host: 'smtp.example.test', port: 587, username: 'u', from: 'a@example.test', to: 'b@example.test' } }, headers: { origin: origin(info) } });
	expect(channel.ok(), await channel.text()).toBe(true);
	const dialog = await form(page);
	await category(dialog);
	await reminder(dialog).click();
	const sheet = dialog.getByRole('dialog', { name: 'Recordatorio' });
	await expect(sheet.getByText(/Recordatorio: E2E categoría.*correo/)).toBeVisible();
	await expect(sheet.getByText('El aviso nunca incluye el monto.')).toBeVisible();
});

async function overrideEntry(page: Page, entryId: string, patch: Record<string, unknown>) {
	await page.route('**/api/entries?*', async (route) => {
		const response = await route.fetch();
		const entries = (await response.json()) as Record<string, unknown>[];
		await route.fulfill({ response, json: entries.map((entry) => (entry.id === entryId ? { ...entry, ...patch } : entry)) });
	});
}

test('unchanged_past_remind_at_not_resent', async ({ page }, info) => {
	const { account, category } = await setup(page, info, 'past-unchanged');
	const entry = (await post(page, info, '/api/entries', { kind: 'expense', amount: '1', account_id: account.id, category_id: category.id, occurred_at: `${plusDays(1)}T08:00`, idempotency_key: crypto.randomUUID() })) as { id: string };
	await overrideEntry(page, entry.id, { remind_at: '01/01/20 08:00', remind_local: '2020-01-01T08:00' });
	await openList(page, plusDays(1));
	await page.getByRole('button', { name: /E2E categoría/ }).click();
	const dialog = page.getByRole('dialog', { name: 'Editar movimiento' });
	await dialog.getByRole('button', { name: 'Mostrar más' }).click();
	const patched = page.waitForRequest((request) => request.method() === 'PATCH' && request.url().endsWith(`/api/entries/${entry.id}`));
	await dialog.getByLabel('Descripción').fill('cambio');
	await save(dialog).click();
	expect('remind_at' in (await patched).postDataJSON()).toBe(false);
});

test('non_creator_no_editor', async ({ page }, info) => {
	const owner = await makeUser(page, uniq(`e2e-reminder-owner-${info.project.name}@example.test`), 'es');
	const editor = await makeUser(page, uniq(`e2e-reminder-editor-${info.project.name}@example.test`), 'es');
	await page.request.post('/api/auth/login', { data: owner, headers: { origin: origin(info) } });
	const account = (await post(page, info, '/api/accounts', { name: 'E2E compartida', currency: 'CRC', type: 'bank', initial_balance: '0' })) as { id: string };
	const category = (await post(page, info, '/api/categories', { name: 'E2E categoría', kind: 'expense' })) as { id: string };
	await post(page, info, '/api/entries', { kind: 'expense', amount: '1', account_id: account.id, category_id: category.id, occurred_at: `${plusDays(1)}T08:00`, idempotency_key: crypto.randomUUID() });
	const share = await page.request.put(`/api/accounts/${account.id}/shares`, { data: { email: editor.email, permission: 'edit' }, headers: { origin: origin(info) } });
	expect(share.ok(), await share.text()).toBe(true);
	await post(page, info, '/api/auth/login', editor);
	await openList(page, plusDays(1));
	await page.getByRole('button', { name: /E2E categoría/ }).click();
	const dialog = page.getByRole('dialog', { name: 'Editar movimiento' });
	await dialog.getByRole('button', { name: 'Mostrar más' }).click();
	await expect(dialog.getByRole('button', { name: /Recordarme|Sin recordatorio|Quitar recordatorio/ })).toHaveCount(0);
	await expect(page.getByRole('dialog', { name: 'Recordatorio' })).toHaveCount(0);
});

test('day_before_edges', async () => {
	expect(shortcutValue('day_before', '2028-03-01T08:00')).toBe('2028-02-29T08:00');
	expect(shortcutValue('day_before', '2027-01-01T08:00')).toBe('2026-12-31T08:00');
});

test('valid_local_calendar', async () => {
	expect(isValidLocal('2028-02-29T08:00')).toBe(true);
	expect(isValidLocal('2027-02-31T08:00')).toBe(false);
});

test('invalid_custom_date', async ({ page }, info) => {
	await setup(page, info, 'invalid');
	const dialog = await form(page);
	await reminder(dialog).click();
	const sheet = dialog.getByRole('dialog', { name: 'Recordatorio' });
	await option(sheet, 'Personalizado').click();
	await sheet.getByLabel('Fecha (dd/MM/aa)').fill('31/02/27');
	await sheet.getByLabel('Hora (24 h)').fill('08:00');
	await expect(sheet.getByRole('alert')).toBeVisible();
	await expect(sheet.getByRole('button', { name: 'Listo' })).toBeDisabled();
});

test('invalid_custom_time', async ({ page }, info) => {
	await setup(page, info, 'badtime');
	const dialog = await form(page);
	await reminder(dialog).click();
	const sheet = dialog.getByRole('dialog', { name: 'Recordatorio' });
	await option(sheet, 'Personalizado').click();
	await sheet.getByLabel('Fecha (dd/MM/aa)').fill(plusDays(2).slice(8) + '/' + plusDays(2).slice(5, 7) + '/' + plusDays(2).slice(2, 4));
	await sheet.getByLabel('Hora (24 h)').fill('08:00');
	await expect(sheet.getByRole('button', { name: 'Listo' })).toBeEnabled();
	for (const time of ['25:00', '24:00', '12:60']) {
		await sheet.getByLabel('Hora (24 h)').fill(time);
		await expect(sheet.getByRole('alert'), time).toBeVisible();
		await expect(sheet.getByRole('button', { name: 'Listo' }), time).toBeDisabled();
	}
});

test('keyboard', async ({ page }, info) => {
	await setup(page, info, 'keyboard');
	const dialog = await form(page);
	await dialog.getByLabel('Fecha').fill(plusDays(2)); // "A la hora" must still be in the future to be selectable
	await dialog.getByLabel('Hora').fill('08:00');
	await reminder(dialog).click();
	const sheet = dialog.getByRole('dialog', { name: 'Recordatorio' });
	const none = sheet.getByRole('radio', { name: 'Sin recordatorio' });
	await expect(none).toBeFocused();
	await none.press('ArrowDown');
	await expect(sheet.getByRole('radio', { name: 'A la hora del movimiento' })).toBeChecked();
	const done = sheet.getByRole('button', { name: 'Listo' });
	await done.focus();
	await page.keyboard.press('Tab');
	await expect(sheet.locator(':focus')).toHaveCount(1);
	const first = sheet.getByRole('button', { name: 'Cerrar' });
	await expect(first).toBeFocused();
	await page.keyboard.press('Shift+Tab');
	await expect(done).toBeFocused();
	await sheet.press('Escape');
	await expect(sheet).toBeHidden();
	await expect(dialog).toBeVisible();
	await expect(reminder(dialog)).toBeFocused();
});

test('sheet_vs_dialog', async ({ page }, info) => {
	await setup(page, info, 'layout');
	const dialog = await form(page);
	await reminder(dialog).click();
	const sheet = dialog.getByRole('dialog', { name: 'Recordatorio' });
	const box = (await sheet.boundingBox())!;
	if (info.project.name === 'mobile') expect(box.y + box.height).toBe(844);
	else expect(box.width).toBe(440);
});

test('escape_outside_sheet_closes_sheet_only', async ({ page }, info) => {
	await setup(page, info, 'esc-outside');
	const dialog = await form(page);
	await reminder(dialog).click();
	const sheet = dialog.getByRole('dialog', { name: 'Recordatorio' });
	await expect(sheet).toBeVisible();
	await page.evaluate(() => (document.activeElement as HTMLElement).blur());
	await page.keyboard.press('Escape');
	await expect(sheet).toBeHidden();
	await expect(dialog).toBeVisible();
});
