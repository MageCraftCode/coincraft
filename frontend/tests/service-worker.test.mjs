import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { stripTypeScriptTypes } from 'node:module';
import test from 'node:test';
import vm from 'node:vm';

const source = await readFile(new URL('../src/service-worker.ts', import.meta.url), 'utf8');

function makeWorker({ fetch: fetchImpl, shell = new Response('<html>cached shell</html>', { headers: { 'Content-Type': 'text/html' } }) }) {
	const listeners = new Map();
	const workerSource = source
		.replace("import { BRAND } from '#lib/brand.ts';", "const BRAND = 'CoinCraft';")
		.replace("import { assets as files, immutable as build, prerendered } from '$app/manifest';", 'const files = []; const build = []; const prerendered = [];')
		.replace("import { version } from '$app/env';", "const version = 'test';");
	const context = {
		self: {
			location: new URL('https://coincraft.test/'),
			addEventListener: (type, listener) => listeners.set(type, listener),
			clients: { claim: async () => {}, matchAll: async () => [], openWindow: async () => {} },
			registration: { showNotification: async () => {} }
		},
		caches: {
			open: async () => ({ addAll: async () => {} }),
			keys: async () => [],
			delete: async () => {},
			match: async (request) => (request === '/index.html' ? (shell === null ? undefined : shell) : undefined)
		},
		fetch: fetchImpl,
		Request,
		Response,
		URL,
		setTimeout,
		clearTimeout,
		Promise,
		console,
		module: { exports: {} },
		exports: {}
	};
	vm.runInNewContext(stripTypeScriptTypes(workerSource, { mode: 'strip' }), context, { filename: 'service-worker.ts' });
	return {
		fetch: listeners.get('fetch'),
		async navigate(url = 'https://coincraft.test/entries') {
			let response;
			listeners.get('fetch')({
				request: { url, method: 'GET', mode: 'navigate' },
				respondWith(value) {
					response = Promise.resolve(value);
				}
			});
			return response;
		}
	};
}

function beforeDeadline(promise, deadlineMs = 4500) {
	return new Promise((resolve, reject) => {
		const timeout = setTimeout(() => reject(new Error('navigation response exceeded test deadline')), deadlineMs);
		promise.then(
			(value) => {
				clearTimeout(timeout);
				resolve(value);
			},
			(error) => {
				clearTimeout(timeout);
				reject(error);
			}
		);
	});
}

for (const status of [404, 503]) {
	test(`navigation HTTP ${status} falls back to the cached shell`, async () => {
		const worker = makeWorker({ fetch: async () => new Response('unavailable', { status }) });
		const response = await beforeDeadline(worker.navigate());
		assert.equal(response.status, 200);
		assert.match(await response.text(), /cached shell/);
	});
}

test('a hanging navigation fetch falls back after the finite deadline', async () => {
	const worker = makeWorker({ fetch: () => new Promise(() => {}) });
	const start = Date.now();
	const response = await beforeDeadline(worker.navigate());
	assert.equal(response.status, 200);
	assert.match(await response.text(), /cached shell/);
	assert.ok(Date.now() - start < 4500);
});

test('a rejected navigation fetch falls back to the cached shell', async () => {
	const worker = makeWorker({ fetch: async () => { throw new Error('network unavailable'); } });
	const response = await beforeDeadline(worker.navigate());
	assert.equal(response.status, 200);
	assert.match(await response.text(), /cached shell/);
});

test('a late navigation rejection is handled after timeout', async () => {
	let unhandled;
	const onUnhandled = (reason) => (unhandled = reason);
	process.on('unhandledRejection', onUnhandled);
	try {
		const worker = makeWorker({
			fetch: () => new Promise((_, reject) => setTimeout(() => reject(new Error('late network failure')), 4000))
		});
		const response = await beforeDeadline(worker.navigate(), 3800);
		assert.equal(response.status, 200);
		await new Promise((resolve) => setTimeout(resolve, 600));
		assert.equal(unhandled, undefined);
	} finally {
		process.off('unhandledRejection', onUnhandled);
	}
});

test('a missing cached shell returns a finite HTML 503', async () => {
	const worker = makeWorker({ fetch: async () => { throw new Error('offline'); }, shell: null });
	const response = await beforeDeadline(worker.navigate());
	assert.equal(response.status, 503);
	assert.match(response.headers.get('content-type'), /text\/html/);
	assert.match(await response.text(), /temporarily unavailable/i);
});

test('API requests bypass the service worker fetch handler', async () => {
	let responseWasSet = false;
	const worker = makeWorker({ fetch: async () => new Response() });
	for (const url of ['https://coincraft.test/api', 'https://coincraft.test/api/summary']) {
		worker.fetch({
			request: new Request(url),
			respondWith() {
				responseWasSet = true;
			}
		});
	}
	assert.equal(responseWasSet, false);
});

test('a navigation redirect (a proxy login) reaches the browser instead of the cached shell', async () => {
	// With redirect mode "manual", as navigations use, fetch answers an opaque response: not ok, status 0.
	const redirect = { ok: false, status: 0, type: 'opaqueredirect' };
	const worker = makeWorker({ fetch: async () => redirect });
	assert.equal(await beforeDeadline(worker.navigate()), redirect);
});
