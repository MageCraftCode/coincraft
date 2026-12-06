import { client, ok } from '#lib/api.ts';
import { t } from '#lib/i18n.svelte.ts';

const KEY = 'pw.push.id';
const workerReadyTimeoutMs = 5000;

const pushSupported = () => 'serviceWorker' in navigator && 'PushManager' in window && 'Notification' in window;
type PushUnavailable = 'install' | 'unsupported';
export type PushEnableIssue = PushUnavailable | 'denied' | 'dismissed' | 'worker' | 'failed';

export function pushUnavailable(): PushUnavailable | '' {
	const standalone = (navigator as Navigator & { standalone?: boolean }).standalone;
	const ios = typeof standalone === 'boolean' || /iPhone|iPad|iPod/.test(navigator.userAgent);
	if (ios && !standalone && !matchMedia('(display-mode: standalone)').matches) return 'install';
	return pushSupported() ? '' : 'unsupported';
}

export const pushDeviceId = () => localStorage.getItem(KEY);

export async function hasPushSubscription(): Promise<boolean | undefined> {
	try {
		const reg = await navigator.serviceWorker.getRegistration();
		return !!(await reg?.pushManager.getSubscription());
	} catch {
		// A failed lookup leaves the browser state unknown.
		return undefined;
	}
}

const b64 = (buf: ArrayBuffer | null) => (buf ? btoa(String.fromCharCode(...new Uint8Array(buf))).replaceAll('+', '-').replaceAll('/', '_').replace(/=+$/, '') : '');
const fromB64 = (s: string) => Uint8Array.from(atob(s.replaceAll('-', '+').replaceAll('_', '/')), (c) => c.charCodeAt(0));

export function deviceLabel(ua: string): string {
	const browser = /Edg\//.test(ua) ? 'Edge' : /Firefox\//.test(ua) ? 'Firefox' : /Chrome\//.test(ua) ? 'Chrome' : /Safari\//.test(ua) ? 'Safari' : '';
	// Android UAs also say Linux, and iOS ones say Mac OS X, so the mobile systems go first.
	const os = /Android/.test(ua) ? 'Android' : /iPhone|iPad/.test(ua) ? 'iOS' : /Windows/.test(ua) ? 'Windows' : /Mac OS X/.test(ua) ? 'macOS' : /Linux/.test(ua) ? 'Linux' : '';
	return browser ? [browser, os].filter(Boolean).join(' · ') : t('push.browser');
}

async function waitForPushWorker(): Promise<ServiceWorkerRegistration | undefined> {
	let timer: ReturnType<typeof setTimeout> | undefined;
	try {
		// The ready promise never rejects, even when the worker cannot install.
		return await Promise.race([
			navigator.serviceWorker.ready,
			new Promise<undefined>((resolve) => {
				timer = setTimeout(resolve, workerReadyTimeoutMs);
			})
		]);
	} finally {
		clearTimeout(timer);
	}
}

export async function enablePush(): Promise<'ok' | PushEnableIssue> {
	const unavailable = pushUnavailable();
	if (unavailable) return unavailable;
	try {
		// WebKit needs the click's user activation to open the permission prompt.
		const permission = Notification.permission === 'granted' ? 'granted' : await Notification.requestPermission();
		if (permission !== 'granted') return permission === 'denied' ? 'denied' : 'dismissed';
		const reg = await waitForPushWorker();
		if (!reg) return 'worker';
		const { key } = await ok(client.GET('/push/key'));
		const sub = await reg.pushManager.subscribe({ userVisibleOnly: true, applicationServerKey: fromB64(key) });
		const device = await ok(client.POST('/me/push-subscriptions', { body: { endpoint: sub.endpoint, p256dh: b64(sub.getKey('p256dh')), auth: b64(sub.getKey('auth')), label: deviceLabel(navigator.userAgent) } }));
		localStorage.setItem(KEY, device.id);
		return 'ok';
	} catch {
		return 'failed';
	}
}

export async function disablePushHere(): Promise<void> {
	const id = pushDeviceId();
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
