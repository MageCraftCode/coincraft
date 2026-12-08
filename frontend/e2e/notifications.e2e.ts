import { expect, test, type Page } from '@playwright/test';
import { createECDH, randomBytes } from 'node:crypto';
import { makeUser, signIn, uniq } from './helpers';

const origin = () => new URL(test.info().project.use.baseURL!).origin;
const user = (page: Page, tag: string) => makeUser(page, uniq(`e2e-not-${tag}-${test.info().project.name}@example.test`), 'es');
const send = async (page: Page, method: 'put' | 'patch', path: string, data: object) => {
	const res = await page.request[method](path, { data, headers: { origin: origin() } });
	expect(res.ok(), await res.text()).toBe(true);
};
const EMAIL = { host: 'smtp.example.test', port: 587, username: 'u', from: 'a@example.test', to: 'b@example.test' };
const TOKEN = '123456:canary-token_abcdefghij0123456789';
const open = async (page: Page) => {
	await page.goto('/settings?tab=notifications');
	await expect(page.getByRole('heading', { name: 'Qué se avisa' })).toBeVisible();
};
const card = (page: Page, name: string) => page.getByRole('region', { name });
// Status pills only: the secret fields also say "Sin configurar".
const pills = (page: Page) => page.locator('section h2 + span');
const channel = (kind: string, over: object = {}) => ({ kind, enabled: true, status: 'unset', last_error_code: null, last_delivery: null, config: {}, secret_updated: null, devices: [], ...over });
const pushFixture = () => ({
	endpoint: `https://push.example.test/${randomBytes(6).toString('hex')}`,
	p256dh: createECDH('prime256v1').generateKeys().toString('base64url'),
	auth: randomBytes(16).toString('base64url')
});
const registerPushDevice = async (page: Page, label: string) => {
	const res = await page.request.post('/api/me/push-subscriptions', {
		data: { ...pushFixture(), label },
		headers: { origin: origin() }
	});
	expect(res.ok(), await res.text()).toBe(true);
	return (await res.json()) as { id: string };
};

test('tab_empty_state', async ({ page }) => {
	await user(page, 'empty');
	await open(page);
	await expect(pills(page)).toHaveText(['Sin configurar', 'Sin configurar', 'Sin configurar']);
	await expect(card(page, 'Notificaciones push').getByRole('button', { name: 'Probar' })).toBeDisabled();
	await expect(card(page, 'Telegram').getByRole('button', { name: 'Probar' })).toBeDisabled();
	await expect(page.getByRole('switch', { name: 'Informe mensual por correo' })).toBeDisabled();
	await expect(page.getByText('Requiere configurar el canal de correo.')).toBeVisible();
});

test('email_save_and_probe_blocked', async ({ page }) => {
	await user(page, 'smtp');
	await open(page);
	const mail = card(page, 'Correo (SMTP)');
	await mail.getByLabel('Servidor').fill('127.0.0.1');
	await mail.getByLabel('Puerto').fill('587');
	await mail.getByLabel('Usuario', { exact: true }).fill('mailuser');
	await mail.getByLabel('Remitente').fill('coincraft@example.test');
	await mail.getByLabel('Destinatario').fill('user@example.test');
	await mail.getByLabel('Contraseña').fill('app-password');
	await mail.getByRole('button', { name: 'Guardar', exact: true }).click();
	// Saving the config before the secret has landed would race it (each tx misses the other's write).
	await expect(mail.getByText(/^Definida · actualizada/)).toBeVisible();
	await mail.getByRole('button', { name: 'Guardar cambios' }).click();
	await expect(mail.getByText('Activo', { exact: true })).toBeVisible();
	await mail.getByRole('button', { name: 'Probar' }).click();
	await expect(mail.getByRole('alert')).toHaveText('Esa dirección de servidor de correo no está permitida.');
});

test('guardar_cambios_saves_typed_secret', async ({ page }) => {
	await user(page, 'smtp-one');
	await open(page);
	const mail = card(page, 'Correo (SMTP)');
	await mail.getByLabel('Servidor').fill('127.0.0.1');
	await mail.getByLabel('Puerto').fill('587');
	await mail.getByLabel('Usuario', { exact: true }).fill('mailuser');
	await mail.getByLabel('Remitente').fill('coincraft@example.test');
	await mail.getByLabel('Destinatario').fill('user@example.test');
	await mail.getByLabel('Contraseña').fill('app-password');
	await mail.getByRole('button', { name: 'Guardar cambios' }).click();
	await expect(mail.getByText('Activo', { exact: true })).toBeVisible();
	await expect(mail.getByText(/^Definida · actualizada/)).toBeVisible();
});

test('guardar_cambios_secret_failure_skips_config', async ({ page }) => {
	await user(page, 'tg-bad');
	await open(page);
	const tg = card(page, 'Telegram');
	const puts: string[] = [];
	page.on('request', (r) => r.method() === 'PUT' && puts.push(new URL(r.url()).pathname));
	await tg.getByLabel('Token del bot').fill('not-a-token');
	await tg.getByLabel('Chat id').fill('123456789');
	await tg.getByRole('button', { name: 'Guardar cambios' }).click();
	await expect(tg.getByRole('alert')).toBeVisible();
	expect(puts).toEqual(['/api/me/secrets/telegram_bot_token']);
	await expect(pills(page).nth(2)).toHaveText('Sin configurar');
});

test('guardar_cambios_double_click_saves_once_and_never_leaks_secret', async ({ page }) => {
	await user(page, 'smtp-dbl');
	await open(page);
	const mail = card(page, 'Correo (SMTP)');
	const puts: string[] = [];
	const bodies: string[] = [];
	const SECRET = 'unique smtp phrase xq';
	page.on('request', (r) => r.method() === 'PUT' && puts.push(new URL(r.url()).pathname));
	page.on('response', async (r) => r.url().includes('/api/') && bodies.push(await r.text().catch(() => '')));
	await mail.getByLabel('Servidor').fill('127.0.0.1');
	await mail.getByLabel('Puerto').fill('587');
	await mail.getByLabel('Usuario', { exact: true }).fill('mailuser');
	await mail.getByLabel('Remitente').fill('coincraft@example.test');
	await mail.getByLabel('Destinatario').fill('user@example.test');
	await mail.getByLabel('Contraseña').fill(SECRET);
	await mail.getByRole('button', { name: 'Guardar cambios' }).dblclick();
	await expect(mail.getByText('Activo', { exact: true })).toBeVisible();
	await expect(mail.getByText(/^Definida · actualizada/)).toBeVisible();
	expect(puts).toEqual(['/api/me/secrets/smtp_password', '/api/me/channels/email']);
	expect(await page.content()).not.toContain(SECRET);
	expect(bodies.filter((b) => b.includes(SECRET))).toEqual([]);
});

test('failing_state_render', async ({ page }) => {
	await user(page, 'fail');
	const failing = channel('email', { status: 'failing', last_error_code: 'smtp_auth_rejected', config: EMAIL, secret_updated: '03/11/26 07:00' });
	let reactivated = false;
	await page.route('**/api/me/channels/email', (r) => r.fulfill({ json: reactivated ? { ...failing, status: 'ok', last_error_code: null } : failing }));
	await page.route('**/api/me/channels/email/reactivate', (r) => {
		reactivated = true;
		return r.fulfill({ json: { ...failing, status: 'ok', last_error_code: null } });
	});
	await open(page);
	const mail = card(page, 'Correo (SMTP)');
	await expect(mail.getByRole('alert')).toContainText('smtp_auth_rejected');
	await expect(mail.getByRole('alert')).toContainText('El servidor rechazó el usuario o la contraseña.');
	await expect(pills(page)).toHaveText(['Sin configurar', 'Fallando', 'Sin configurar']);
	await mail.getByRole('button', { name: 'Volver a activar' }).click();
	await expect(mail.getByText('Activo', { exact: true })).toBeVisible();
	expect(reactivated).toBe(true);
});

test('telegram_detect', async ({ page }) => {
	await user(page, 'tg');
	await open(page);
	const tg = card(page, 'Telegram');
	await expect(tg.getByRole('button', { name: 'Detectar chat id' })).toBeDisabled();
	await send(page, 'put', '/api/me/secrets/telegram_bot_token', { value: TOKEN });
	await open(page);
	await expect(tg.getByRole('button', { name: 'Detectar chat id' })).toBeEnabled();
	await page.route('**/api/me/channels/telegram/detect', (r) => r.fulfill({ json: { chat_id: '123456789', first_name: 'Pat' } }));
	await tg.getByRole('button', { name: 'Detectar chat id' }).click();
	await expect(tg.getByLabel('Chat id')).toHaveValue('123456789');
	await expect(tg.getByText('Chat detectado: Pat. Pulsa Guardar cambios.')).toBeVisible();
	await page.unroute('**/api/me/channels/telegram/detect');
	await page.route('**/api/me/channels/telegram/detect', (r) => r.fulfill({ status: 404, json: { code: 'chat_not_found', message: 'x' } }));
	await tg.getByRole('button', { name: 'Detectar chat id' }).click();
	await expect(tg.getByRole('alert')).toContainText('No se encontró ningún mensaje para el bot.');
});

for (const permission of ['denied', 'default'] as const) {
	test(`push explains ${permission === 'denied' ? 'blocked' : 'dismissed'} permission`, async ({ page }) => {
		await user(page, `push-${permission}`);
		await page.addInitScript((decision) => {
			// Headless Chromium already reports 'denied'; force 'default' so the click path is exercised.
			Object.defineProperty(Notification, 'permission', { get: () => 'default' });
			Notification.requestPermission = () => Promise.resolve(decision);
		}, permission);
		await open(page);
		const push = card(page, 'Notificaciones push');
		await push.getByRole('button', { name: 'Activar en este dispositivo' }).click();
		await expect(push.getByRole('alert')).toContainText(permission === 'denied' ? 'bloqueadas las notificaciones' : 'No se concedió el permiso');
		await expect(push.getByRole('button', { name: 'Volver a activar' })).toBeVisible();
	});
}

for (const otherDevice of [false, true]) {
	test(`push enrolls the current device ${otherDevice ? 'alongside another' : 'first'}`, async ({ page }) => {
		await user(page, otherDevice ? 'push-second' : 'push-first');
		if (otherDevice) await registerPushDevice(page, 'Otro dispositivo');
		await page.addInitScript(({ endpoint, p256dh, auth }) => {
			Object.defineProperty(navigator, 'standalone', { value: true });
			let allowed = false;
			Object.defineProperty(Notification, 'permission', { get: () => allowed ? 'granted' : 'default' });
			Notification.requestPermission = async () => {
				if (!navigator.userActivation.isActive) throw new Error('Missing user activation');
				allowed = true;
				return 'granted';
			};
			const decode = (value: string) => Uint8Array.from(atob(value.replaceAll('-', '+').replaceAll('_', '/')), (c) => c.charCodeAt(0)).buffer;
			let subscription: object | null = null;
			const registration = {
				pushManager: {
					getSubscription: async () => subscription,
					subscribe: async () => {
						if (!allowed) throw new Error('Missing notification permission');
						subscription = { endpoint, getKey: (name: string) => decode(name === 'p256dh' ? p256dh : auth) };
						return subscription;
					}
				}
			};
			Object.defineProperty(navigator.serviceWorker, 'ready', { value: Promise.resolve(registration) });
			Object.defineProperty(navigator.serviceWorker, 'getRegistration', { value: async () => registration });
		}, pushFixture());
		await open(page);
		const push = card(page, 'Notificaciones push');
		if (otherDevice) await expect(push.getByText('Otro dispositivo')).toBeVisible();
		await push.getByRole('button', { name: 'Activar en este dispositivo' }).click();
		await expect(push.getByText('Este dispositivo', { exact: true })).toBeVisible();
		await expect(push.getByRole('listitem')).toHaveCount(otherDevice ? 2 : 1);
		await expect(push.getByRole('button', { name: 'Activar en este dispositivo' })).toHaveCount(0);
		await expect(push.getByRole('button', { name: 'Probar' })).toBeEnabled();
	});
}

// Browser push stub whose permission starts 'denied' and can be flipped from the page (window.__perm), like the system settings would.
const stubPushWithPermission = (page: Page) =>
	page.addInitScript(({ endpoint, p256dh, auth }) => {
		Object.defineProperty(navigator, 'standalone', { value: true });
		const w = window as unknown as { __perm: NotificationPermission };
		w.__perm = 'denied';
		Object.defineProperty(Notification, 'permission', { get: () => w.__perm });
		Notification.requestPermission = async () => w.__perm;
		const decode = (value: string) => Uint8Array.from(atob(value.replaceAll('-', '+').replaceAll('_', '/')), (c) => c.charCodeAt(0)).buffer;
		let subscription: object | null = null;
		const registration = {
			pushManager: {
				getSubscription: async () => subscription,
				subscribe: async () => (subscription = { endpoint, getKey: (name: string) => decode(name === 'p256dh' ? p256dh : auth) })
			}
		};
		Object.defineProperty(navigator.serviceWorker, 'ready', { value: Promise.resolve(registration) });
		Object.defineProperty(navigator.serviceWorker, 'getRegistration', { value: async () => registration });
	}, pushFixture());

test('push drops the blocked warning once the permission is allowed and enabling is retried', async ({ page }) => {
	await user(page, 'push-unblock');
	await stubPushWithPermission(page);
	await open(page);
	const push = card(page, 'Notificaciones push');
	await expect(push.getByRole('alert')).toContainText('bloqueadas las notificaciones');
	await page.evaluate(() => ((window as unknown as { __perm: string }).__perm = 'granted'));
	await push.getByRole('button', { name: 'Volver a activar' }).click();
	await expect(push.getByText('Este dispositivo', { exact: true })).toBeVisible();
	await expect(push.getByRole('alert')).toHaveCount(0);
});

test('push drops the blocked warning when the page becomes visible after allowing', async ({ page }) => {
	await user(page, 'push-visible');
	await stubPushWithPermission(page);
	await open(page);
	const push = card(page, 'Notificaciones push');
	await expect(push.getByRole('alert')).toContainText('bloqueadas las notificaciones');
	await page.evaluate(() => {
		(window as unknown as { __perm: string }).__perm = 'granted';
		document.dispatchEvent(new Event('visibilitychange'));
	});
	await expect(push.getByRole('alert')).toHaveCount(0);
});

test('push does not report a failed enrolment when only the device list reload fails', async ({ page }) => {
	await user(page, 'push-reload');
	await stubPushWithPermission(page);
	await page.addInitScript(() => ((window as unknown as { __perm: string }).__perm = 'granted'));
	let enrolled = false;
	await page.route('**/api/me/push-subscriptions', async (route) => {
		const res = await route.fetch();
		if (route.request().method() === 'POST') enrolled = true;
		await route.fulfill({ response: res });
	});
	await page.route('**/api/me/channels/push', (route) => (enrolled ? route.fulfill({ status: 500, json: { code: 'internal' } }) : route.continue()));
	await open(page);
	const push = card(page, 'Notificaciones push');
	await push.getByRole('button', { name: 'Activar en este dispositivo' }).click();
	await expect.poll(() => enrolled).toBe(true);
	await expect(push.getByText('No se pudo activar el push')).toHaveCount(0);
});

test('push offers re-enrollment for a stale browser subscription', async ({ page }) => {
	await user(page, 'push-stale');
	const { id } = await registerPushDevice(page, 'Suscripción anterior');
	await page.addInitScript((deviceId) => {
		localStorage.setItem('pw.push.id', deviceId);
		Object.defineProperty(Notification, 'permission', { get: () => 'granted' });
		Object.defineProperty(navigator.serviceWorker, 'getRegistration', {
			value: async () => ({ pushManager: { getSubscription: async () => null } })
		});
	}, id);
	await open(page);
	const push = card(page, 'Notificaciones push');
	await expect(push.getByRole('alert')).toContainText('Este dispositivo ya no está suscrito.');
	await expect(push.getByText('Este dispositivo', { exact: true })).toHaveCount(0);
	await expect(push.getByRole('button', { name: 'Volver a activar' })).toBeEnabled();
});

test('push reports an unavailable worker and allows retry', async ({ page }) => {
	await user(page, 'push-worker');
	await page.addInitScript(() => {
		Object.defineProperty(Notification, 'permission', { get: () => 'granted' });
		Object.defineProperty(navigator.serviceWorker, 'ready', { value: new Promise(() => {}) });
	});
	await open(page);
	await page.clock.install();
	const push = card(page, 'Notificaciones push');
	await push.getByRole('button', { name: 'Activar en este dispositivo' }).click();
	await expect(push.getByRole('button', { name: 'Procesando…' })).toBeDisabled();
	await page.clock.fastForward(5000);
	await expect(push.getByRole('alert')).toContainText('Vuelve a abrir CoinCraft');
	await expect(push.getByRole('button', { name: 'Volver a activar' })).toBeEnabled();
});

for (const iphoneTab of [false, true]) {
	test(`push offers guidance ${iphoneTab ? 'in an iPhone browser tab' : 'without Web Push support'}`, async ({ page }) => {
		await user(page, iphoneTab ? 'push-tab' : 'push-unsupported');
		await page.addInitScript((tab) => {
			if (tab) Object.defineProperty(navigator, 'standalone', { value: false });
			else Reflect.deleteProperty(window, 'PushManager');
		}, iphoneTab);
		await open(page);
		const push = card(page, 'Notificaciones push');
		await expect(push.getByRole('alert')).toContainText(iphoneTab ? 'Compartir › Añadir a pantalla de inicio' : 'Este navegador no admite notificaciones push.');
		await expect(push.getByRole('button', { name: /Activar en este dispositivo|Volver a activar/ })).toHaveCount(0);
	});
}

test('monthly_report_toggle', async ({ page }) => {
	await user(page, 'report');
	await send(page, 'put', '/api/me/secrets/smtp_password', { value: 'app-password' });
	await send(page, 'put', '/api/me/channels/email', { enabled: true, config: EMAIL });
	await open(page);
	const sw = page.getByRole('switch', { name: 'Informe mensual por correo' });
	await expect(sw).toBeEnabled();
	await sw.click();
	await expect(sw).toHaveAttribute('aria-checked', 'true');
	expect(((await (await page.request.get('/api/me')).json()) as { monthly_report: boolean }).monthly_report).toBe(true);
});

test('entries_toggle', async ({ page }) => {
	await user(page, 'every');
	await open(page);
	const sw = page.getByRole('switch', { name: 'Avisar cada movimiento' });
	await expect(sw).toHaveAttribute('aria-checked', 'false');
	await sw.click();
	await expect(sw).toHaveAttribute('aria-checked', 'true');
	expect(((await (await page.request.get('/api/me')).json()) as { notify_entries: boolean }).notify_entries).toBe(true);
});

test('logout_unsubscribes', async ({ page }) => {
	await user(page, 'out');
	await page.goto('/');
	const id = '11111111-1111-4111-8111-111111111111';
	await page.evaluate((v) => localStorage.setItem('pw.push.id', v), id);
	const seen: string[] = [];
	await page.route(`**/api/me/push-subscriptions/${id}`, (r) => {
		seen.push(`${r.request().method()} push`);
		return r.fulfill({ json: { ok: true } });
	});
	await page.route('**/api/auth/logout', (r) => {
		seen.push('logout');
		return r.continue();
	});
	if (test.info().project.name === 'mobile') await page.getByRole('button', { name: 'Abrir menú' }).click();
	await page.getByRole('button', { name: 'Cerrar sesión' }).click();
	await expect(page).toHaveURL(/\/login$/);
	expect(seen).toEqual(['DELETE push', 'logout']);
});

test('logout_deletes_subscription_even_if_unsubscribe_fails', async ({ page }) => {
	await user(page, 'outfail');
	await page.addInitScript(() => {
		navigator.serviceWorker.getRegistration = () => Promise.reject(new Error('boom'));
	});
	await page.goto('/');
	const id = '22222222-2222-4222-8222-222222222222';
	await page.evaluate((v) => localStorage.setItem('pw.push.id', v), id);
	const deleted = page.waitForRequest((r) => r.method() === 'DELETE' && r.url().endsWith(`/api/me/push-subscriptions/${id}`));
	await page.route(`**/api/me/push-subscriptions/${id}`, (r) => r.fulfill({ json: { ok: true } }));
	if (test.info().project.name === 'mobile') await page.getByRole('button', { name: 'Abrir menú' }).click();
	await page.getByRole('button', { name: 'Cerrar sesión' }).click();
	await deleted;
	await expect(page).toHaveURL(/\/login$/);
});

test('logout_removes_server_row', async ({ page }) => {
	const u = await user(page, 'outreal');
	const { id } = await registerPushDevice(page, 'Chrome · Linux');
	await page.goto('/');
	await page.evaluate((v) => localStorage.setItem('pw.push.id', v), id);
	if (test.info().project.name === 'mobile') await page.getByRole('button', { name: 'Abrir menú' }).click();
	await page.getByRole('button', { name: 'Cerrar sesión' }).click();
	await expect(page).toHaveURL(/\/login$/);
	await signIn(page, u.email, u.password);
	const ch = (await (await page.request.get('/api/me/channels/push')).json()) as { devices: unknown[]; status: string };
	expect(ch.devices).toHaveLength(0);
	expect(ch.status).toBe('unset');
});

test('import_tab_keeps_import_token_only', async ({ page }) => {
	await user(page, 'imp');
	await page.goto('/settings?tab=import');
	await expect(page.locator('[data-kind="import_token"]')).toBeVisible();
	await expect(page.getByText(/^Token de /).first()).toBeVisible();
	await expect(page.getByText(/SMTP|Telegram/)).toHaveCount(0);
});

test('howto_collapsed_when_configured', async ({ page }) => {
	await user(page, 'howto');
	await open(page);
	const how = card(page, 'Telegram').locator('details');
	await expect(how).toHaveAttribute('open', '');
	await send(page, 'put', '/api/me/secrets/telegram_bot_token', { value: TOKEN });
	await send(page, 'put', '/api/me/channels/telegram', { enabled: true, config: { chat_id: '123456789' } });
	await open(page);
	await expect(how).not.toHaveAttribute('open', '');
});

test('tab_strip_not_clipped_with_icons', async ({ page }) => {
	await user(page, 'strip');
	await open(page);
	const tab = page.getByRole('tab', { name: 'Notificaciones' });
	await expect(tab.locator('svg')).toBeVisible();
	const box = await tab.boundingBox();
	const strip = (await page.getByRole('tablist').boundingBox())!;
	expect(box!.x).toBeGreaterThanOrEqual(strip.x);
	expect(box!.x + box!.width).toBeLessThanOrEqual(strip.x + strip.width + 0.5);
});
