import { execFileSync } from 'node:child_process';
import { createHmac, randomBytes } from 'node:crypto';
import { expect, type Locator, type Page } from '@playwright/test';
import { crAtFrom } from './crtime';

export const ADMIN = process.env.E2E_ADMIN_EMAIL ?? 'e2e-admin@example.test';
export const PW = process.env.E2E_ADMIN_PASSWORD!;
/** Argon2 runs on 2 permits server-side, so parallel workers queue behind each other's hashes. */
export const HASH_WAIT = { timeout: 8_000 };

declare global {
	interface Window {
		__offlineApiGate?: { blocked: boolean; paths: string[] };
	}
}

function installOfflineApiGate() {
	const existing = window.__offlineApiGate;
	if (existing) {
		existing.blocked = sessionStorage.getItem('offline-api-blocked') === 'true';
		existing.paths.length = 0;
		return;
	}
	const gate = { blocked: sessionStorage.getItem('offline-api-blocked') === 'true', paths: [] as string[] };
	Object.defineProperty(window, '__offlineApiGate', { value: gate });
	const nativeFetch = window.fetch.bind(window);
	window.fetch = async (input, init) => {
		const url = new URL(input instanceof Request ? input.url : String(input), location.href);
		if (url.origin === location.origin && url.pathname.startsWith('/api/') && gate.blocked) {
			gate.paths.push(url.pathname);
			throw new TypeError('Failed to fetch');
		}
		return nativeFetch(input, init);
	};
}

export async function installOfflineApiGateForPage(page: Page) {
	await page.addInitScript(installOfflineApiGate);
}

export async function signIn(page: Page, email = ADMIN, password = PW) {
	await page.goto('/login');
	await page.getByLabel('Email').fill(email);
	await page.getByLabel('Password').fill(password);
	await page.getByRole('button', { name: 'Sign in' }).click();
	// The Resumen headline renders from /summary, so it proves both the session and the API.
	await expect(page.getByTestId('headline')).toBeVisible(HASH_WAIT);
	// The page cannot say whose session it is; the profile can.
	const me = await page.request.get('/api/me', { timeout: 10_000 });
	expect(me.ok(), `GET /api/me ${me.status()}: ${await me.text()}`).toBe(true);
	expect((await me.json()).email).toBe(email);
}

/** Create an invited user through the public API and leave that user signed in. */
export async function makeUser(page: Page, email: string, language: 'en' | 'es' = 'en') {
	const health = await page.request.get('/api/health');
	const origin = new URL(health.url()).origin;
	const login = await page.request.post('/api/auth/login', { data: { email: ADMIN, password: PW }, headers: { origin } });
	expect(login.ok(), await login.text()).toBe(true);
	// The app pool waits 2 s for a connection, so under 6+ parallel workers a 5xx here is transient: retry it (4xx still fails at once).
	let invite = await page.request.post('/api/admin/invites', { headers: { origin } });
	for (let i = 0; i < 3 && invite.status() >= 500; i++) {
		console.warn(`makeUser: invite answered ${invite.status()} (retry ${i + 1}): ${await invite.text()}`);
		invite = await page.request.post('/api/admin/invites', { headers: { origin } });
	}
	expect(invite.ok(), await invite.text()).toBe(true);
	const { token } = (await invite.json()) as { token: string };
	const accept = await page.request.post('/api/auth/accept-invite', { data: { token, email, password: PW, language }, headers: { origin } });
	expect(accept.ok(), await accept.text()).toBe(true);
	return { email, password: PW };
}

export async function blockOfflineApi(page: Page) {
	await page.evaluate(() => sessionStorage.setItem('offline-api-blocked', 'true'));
	await page.evaluate(() => {
		if (window.__offlineApiGate) window.__offlineApiGate.blocked = true;
	});
	return {
		paths: () => page.evaluate(() => window.__offlineApiGate?.paths ?? []),
		restore: () =>
			page.evaluate(() => {
				sessionStorage.setItem('offline-api-blocked', 'false');
				if (window.__offlineApiGate) window.__offlineApiGate.blocked = false;
			})
	};
}

/** RFC 6238 code (SHA-1, 6 digits, 30 s) for a base32 secret at `ms`. */
export function totp(secret: string, ms = Date.now()): string {
	const bits = [...secret.replace(/=+$/, '').toUpperCase()]
		.map((c) => 'ABCDEFGHIJKLMNOPQRSTUVWXYZ234567'.indexOf(c).toString(2).padStart(5, '0'))
		.join('');
	const key = Buffer.from(bits.match(/.{8}/g)!.map((b) => parseInt(b, 2)));
	const msg = Buffer.alloc(8);
	msg.writeBigUInt64BE(BigInt(Math.floor(ms / 30_000)));
	const h = createHmac('sha1', key).update(msg).digest();
	const o = h[h.length - 1] & 15;
	return String((h.readUInt32BE(o) & 0x7fffffff) % 1_000_000).padStart(6, '0');
}

/** Every matched button carries its own aria-label, and no two are the same. */
export async function expectUniqueNames(buttons: Locator, atLeast = 1) {
	const names = await buttons.evaluateAll((els) => els.map((e) => e.getAttribute('aria-label')));
	expect(names.length).toBeGreaterThanOrEqual(atLeast);
	expect(names.every(Boolean)).toBe(true);
	expect(new Set(names).size).toBe(names.length);
}

/** Today's date (YYYY-MM-DD) in the app's default zone; the UTC date is already "tomorrow" 18:00-24:00 there. */
export const crToday = () => new Date().toLocaleDateString('sv-SE', { timeZone: 'America/Costa_Rica' });

/** Today's date, or yesterday's when `latest` (HH:mm local) has not passed yet: a seed at that time is then never in the future. */
export function pastDay(latest: string): string {
	const [day, time] = new Date().toLocaleString('sv-SE', { timeZone: 'America/Costa_Rica' }).split(' ');
	return time.slice(0, 5) > latest ? day : new Date(Date.parse(`${day}T12:00:00Z`) - 864e5).toISOString().slice(0, 10);
}
/** `YYYY-MM-DDTHH:mm` for `time` on `day` (default today); a time still ahead today is clamped to now (see crtime.ts), never moved to another day. */
export const crAt = (time: string, day?: string) => crAtFrom(Date.now(), time, day);

/** Press keypad keys ("12,5" or "00"): digits one by one, "00" as its own key. */
export async function typeAmount(dialog: Locator, keys: string) {
	for (const key of keys.split(/(00|.)/).filter(Boolean)) await dialog.getByRole('group', { name: 'Numeric keypad' }).getByRole('button', { name: key, exact: true }).click();
}

/** A fixed test email plus a random tag, so repeated runs and retries never collide on the same user. */
export const uniq = (email: string) => email.replace('@', `-${randomBytes(3).toString('hex')}@`);

/** Show planned: the top bar button from lg up; on a phone the switch in the Period and accounts panel (opened and closed here). */
export async function planned(page: Page, action: 'flip' | 'expect-on' | 'expect-off') {
	const on = action === 'expect-on';
	const name = /^(Show planned|Mostrar planificados)$/;
	if ((page.viewportSize()?.width ?? 1440) >= 1024) {
		const button = page.getByRole('button', { name });
		if (action === 'flip') await button.click();
		else await expect(button).toHaveAttribute('aria-pressed', String(on));
		return;
	}
	await page.locator('header button[aria-controls="accounts-panel"]').locator('visible=true').first().click();
	const panel = page.getByRole('dialog', { name: /^(Period and accounts|Período y cuentas)$/ });
	const toggle = panel.getByRole('switch', { name });
	if (action === 'flip') await toggle.click();
	else await expect(toggle).toHaveAttribute('aria-checked', String(on));
	await page.keyboard.press('Escape');
	await expect(panel).toHaveCount(0);
}

/** Run one SQL statement on the dev database, for state the API refuses to create (e.g. an imported icon name). */
export const sql = (statement: string) => execFileSync('docker', ['compose', '-f', '../compose.dev.yml', 'exec', '-T', 'db', 'psql', '-v', 'ON_ERROR_STOP=1', '-U', 'coincraft', '-d', 'coincraft', '-c', statement]);
