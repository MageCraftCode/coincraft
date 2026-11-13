import { client, ok } from '#lib/api.ts';
import { t } from '#lib/i18n.svelte.ts';

const KEY = 'pw.push.id';

export const pushSupported = () => 'serviceWorker' in navigator && 'PushManager' in window && 'Notification' in window;

const b64 = (buf: ArrayBuffer | null) => (buf ? btoa(String.fromCharCode(...new Uint8Array(buf))).replaceAll('+', '-').replaceAll('/', '_').replace(/=+$/, '') : '');
const fromB64 = (s: string) => Uint8Array.from(atob(s.replaceAll('-', '+').replaceAll('_', '/')), (c) => c.charCodeAt(0));

export function deviceLabel(ua: string): string {
	const browser = /Edg\//.test(ua) ? 'Edge' : /Firefox\//.test(ua) ? 'Firefox' : /Chrome\//.test(ua) ? 'Chrome' : /Safari\//.test(ua) ? 'Safari' : '';
	// Android UAs also say Linux, and iOS ones say Mac OS X, so the mobile systems go first.
	const os = /Android/.test(ua) ? 'Android' : /iPhone|iPad/.test(ua) ? 'iOS' : /Windows/.test(ua) ? 'Windows' : /Mac OS X/.test(ua) ? 'macOS' : /Linux/.test(ua) ? 'Linux' : '';
	return browser ? [browser, os].filter(Boolean).join(' · ') : t('push.browser');
}

export async function enablePush(): Promise<'ok' | 'denied' | 'unsupported' | 'failed'> {
	if (!pushSupported()) return 'unsupported';
	try {
		if ((await Notification.requestPermission()) !== 'granted') return 'denied';
		const { key } = await ok(client.GET('/push/key'));
		const reg = await navigator.serviceWorker.ready;
		const sub = await reg.pushManager.subscribe({ userVisibleOnly: true, applicationServerKey: fromB64(key) });
		const device = await ok(client.POST('/me/push-subscriptions', { body: { endpoint: sub.endpoint, p256dh: b64(sub.getKey('p256dh')), auth: b64(sub.getKey('auth')), label: deviceLabel(navigator.userAgent) } }));
		localStorage.setItem(KEY, device.id);
		return 'ok';
	} catch {
		return 'failed';
	}
}

export async function disablePushHere(): Promise<void> {
	const id = localStorage.getItem(KEY);
	localStorage.removeItem(KEY);
	// Independent best-effort steps: a failed browser unsubscribe must still drop the server row, and neither may block signing out.
	try {
		if (pushSupported()) await (await navigator.serviceWorker.getRegistration())?.pushManager.getSubscription().then((s) => s?.unsubscribe());
	} catch {
		// ignored on purpose
	}
	try {
		if (id) await client.DELETE('/me/push-subscriptions/{id}', { params: { path: { id } } });
	} catch {
		// ignored on purpose
	}
}
