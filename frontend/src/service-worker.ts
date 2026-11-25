import { BRAND } from '#lib/brand.ts';
import { assets as files, immutable as build, prerendered } from '$app/manifest';
import { version } from '$app/env';

const cacheName = `cache-${version}`;
// Versioned files may be cache-first: each build gets a new cache name.
const cacheAssets = [...build, ...files, ...prerendered].map(({ path }) => path).concat('/index.html');
const navigationTimeoutMs = 3500;
type WorkerEvent = Event & { waitUntil(promise: Promise<unknown>): void };
type WorkerFetchEvent = WorkerEvent & { request: Request; respondWith(response: Response | Promise<Response>): void };

// skipWaiting() is omitted on purpose: static files lag one generation until windows close; navigations are network-first so the shell is never stale.
self.addEventListener('install', (event: WorkerEvent) => {
	event.waitUntil(caches.open(cacheName).then((cache) => cache.addAll(cacheAssets)));
});

self.addEventListener('activate', (event: WorkerEvent) => {
	// claim() lets the first load be controlled, so it works offline without a second visit.
	event.waitUntil(caches.keys().then((keys) => Promise.all(keys.filter((key) => key !== cacheName).map((key) => caches.delete(key)))).then(() => (self as unknown as { clients: { claim(): Promise<void> } }).clients.claim()));
});

self.addEventListener('fetch', (event: WorkerFetchEvent) => {
	const request = event.request;
	const url = new URL(request.url);
	if (request.method !== 'GET' || url.origin !== self.location.origin || url.pathname === '/api' || url.pathname.startsWith('/api/')) return;
	if (request.mode === 'navigate') {
		event.respondWith(
			(async () => {
				let timeout: ReturnType<typeof setTimeout> | undefined;
				let response: Response | undefined;
				try {
					const network = fetch(request);
					response = await Promise.race([
						network,
						new Promise<never>((_, reject) => {
							timeout = setTimeout(() => reject(new Error('Navigation request timed out')), navigationTimeoutMs);
						})
					]);
				} catch {
					// Network failure and timeout both use the locally cached app shell.
				} finally {
					if (timeout) clearTimeout(timeout);
				}
				// A redirect (a proxy's own login) is opaque and not ok: the browser must still follow it.
				if (response && (response.ok || response.type === 'opaqueredirect')) return response;
				const shell = await caches.match('/index.html');
				return shell ?? new Response('<!doctype html><html lang="en"><meta charset="utf-8"><title>CoinCraft unavailable</title><body><h1>CoinCraft is temporarily unavailable</h1><p>The app shell is not cached on this device. Reconnect and try again.</p></body></html>', {
					status: 503,
					headers: { 'Content-Type': 'text/html; charset=utf-8' }
				});
			})()
		);
		return;
	}
	event.respondWith(caches.match(request).then((response) => response ?? fetch(request)));
});

// Payloads carry only {title, body, url}: no amounts (see the message gate in the backend).
self.addEventListener('push', (event: WorkerEvent & { data: { json(): unknown } | null }) => {
	// Empty, non-JSON or non-object payloads (e.g. "123") still show the generic notice: browsers penalise silent pushes.
	let raw: unknown;
	try {
		raw = event.data?.json();
	} catch {
		raw = undefined;
	}
	const data = (typeof raw === 'object' && raw !== null ? raw : {}) as { title?: unknown; body?: unknown; url?: unknown };
	const text = (v: unknown, fallback: string) => (typeof v === 'string' && v ? v : fallback);
	const reg = (self as unknown as { registration: { showNotification(title: string, o: object): Promise<void> } }).registration;
	// Open windows refresh their bell: the notice is already stored when the push goes out.
	const clients = (self as unknown as { clients: { matchAll(): Promise<{ postMessage(m: unknown): void }[]> } }).clients;
	const tell = clients.matchAll().then((all) => all.forEach((c) => c.postMessage({ type: 'push' })));
	event.waitUntil(Promise.all([tell, reg.showNotification(text(data.title, BRAND), { body: text(data.body, ''), data: { url: data.url }, icon: '/icons/icon-192.png' })]));
});

// Exact origin match: a prefix test would accept https://host.evil.example.
function safeTarget(url: unknown, origin: string): string {
	try {
		return typeof url === 'string' && new URL(url, origin).origin === origin ? url : '/';
	} catch {
		return '/';
	}
}

self.addEventListener('notificationclick', (event: WorkerEvent & { notification: { close(): void; data?: { url?: unknown } } }) => {
	event.notification.close();
	const target = safeTarget(event.notification.data?.url, self.location.origin);
	event.waitUntil((self as unknown as { clients: { openWindow(u: string): Promise<unknown> } }).clients.openWindow(target));
});
