import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { stripTypeScriptTypes } from 'node:module';
import test from 'node:test';
import vm from 'node:vm';

const source = await readFile(new URL('../src/lib/api.ts', import.meta.url), 'utf8');
const observationsSource = await readFile(new URL('../src/lib/api-observations.ts', import.meta.url), 'utf8');

function makeObservations() {
	const failures = [];
	const context = {
		URL,
		console: { error: (...args) => failures.push(args) }
	};
	vm.runInNewContext(
		`${stripTypeScriptTypes(observationsSource.replaceAll('export ', ''), { mode: 'strip' })}\nglobalThis.exports = { setApiObservationEpoch, trackApiRequest, publishApiObservation, subscribeApiObservations };`,
		context,
		{ filename: 'api-observations.ts' }
	);
	return { ...context.exports, failures };
}

function makeApi() {
	const clients = [];
	const observations = [];
	const requestEpochs = new WeakMap();
	let epoch = 0;
	const context = {
		createClient() {
			const client = { middlewares: [], use(middleware) { this.middlewares.push(middleware); }, GET() { return Promise.resolve({ data: {} }); } };
			clients.push(client);
			return client;
		},
		goto: async (path) => context.redirects.push(path),
		redirects: [],
		location: { pathname: '/overview', search: '' },
		apiObservation: {
			trackApiRequest(request) {
				requestEpochs.set(request, epoch);
			},
			publishApiObservation(request, outcome, status) {
				observations.push({ epoch: requestEpochs.get(request), path: new URL(request.url).pathname, outcome, status });
			},
			currentApiObservationEpoch: () => epoch
		},
		setEpoch(value) {
			epoch = value;
		},
		observations,
		clients,
		Promise,
		URL,
		Response,
		Request,
		Error
	};
	const code = source
		.replace("import createClient, { type Middleware } from 'openapi-fetch';", 'const createClient = globalThis.createClient;')
		.replace("import { goto } from '$app/navigation';", 'const goto = globalThis.goto;')
		.replace(/import \{[^}]+\} from '\.\/api-observations\.ts';/, 'const { trackApiRequest, publishApiObservation } = globalThis.apiObservation;')
		.replace(/export class ApiError extends Error \{[\s\S]*?\n\}/, 'export class ApiError extends Error { constructor(status, code) { super(code); this.status = status; this.code = code; } }')
		.replaceAll('export ', '');
	vm.runInNewContext(
		`${stripTypeScriptTypes(code, { mode: 'strip' })}\nglobalThis.exports = { client, shellProfileClient };`,
		context,
		{ filename: 'api.ts' }
	);
	return { ...context, middleware: clients.map((client) => client.middlewares[0]) };
}

test('API middleware publishes epoch-tagged success and HTTP error observations', async () => {
	const api = makeApi();
	const middleware = api.middleware[0];
	assert.equal(typeof middleware.onRequest, 'function');
	const request = new Request('https://coincraft.test/api/summary');
	api.setEpoch(4);
	await middleware.onRequest({ request });
	api.setEpoch(5);
	await middleware.onResponse({ request, response: new Response('{"ok":true}', { status: 200 }) });
	assert.deepEqual(api.observations, [{ epoch: 4, path: '/api/summary', outcome: 'success', status: 200 }]);

	const failure = new Request('https://coincraft.test/api/entries');
	await middleware.onRequest({ request: failure });
	await assert.rejects(middleware.onResponse({
		request: failure,
		response: new Response(JSON.stringify({ code: 'invalid_entry' }), { status: 422, headers: { 'Content-Type': 'application/json' } })
	}));
	assert.deepEqual(api.observations[1], { epoch: 5, path: '/api/entries', outcome: 'httpError', status: 422 });
	assert.deepEqual(api.redirects, []);
});

test('successful health responses are not published before the health body is validated', async () => {
	const api = makeApi();
	const middleware = api.middleware[0];
	const request = new Request('https://coincraft.test/api/health');
	await middleware.onRequest({ request });
	await middleware.onResponse({ request, response: new Response('{"status":"degraded","db":"down"}', { status: 200 }) });
	assert.deepEqual(api.observations, []);
});

test('transport failures publish once while intentional aborts are ignored', async () => {
	const api = makeApi();
	const middleware = api.middleware[0];
	assert.equal(typeof middleware.onRequest, 'function');
	const failed = new Request('https://coincraft.test/api/summary');
	await middleware.onRequest({ request: failed });
	await middleware.onError({ request: failed, error: new TypeError('fetch failed') });
	const aborted = new Request('https://coincraft.test/api/summary');
	await middleware.onRequest({ request: aborted });
	await middleware.onError({ request: aborted, error: new DOMException('Aborted', 'AbortError') });
	assert.deepEqual(api.observations, [{ epoch: 0, path: '/api/summary', outcome: 'transportError', status: undefined }]);
});

test('public health authorization and rate-limit errors remain non-redirecting observations', async () => {
	const api = makeApi();
	const middleware = api.middleware[0];
	for (const status of [401, 403, 429]) {
		const request = new Request('https://coincraft.test/api/health');
		await middleware.onRequest({ request });
		await assert.rejects(middleware.onResponse({
			request,
			response: new Response(JSON.stringify({ code: 'unavailable' }), { status, headers: { 'Content-Type': 'application/json' } })
		}));
	}
	assert.equal(api.redirects.length, 0);
	assert.deepEqual(api.observations.map(({ outcome, status }) => [outcome, status]), [[
		'httpError', 401
	], ['httpError', 403], ['httpError', 429]]);
});

test('one API observation subscriber cannot prevent other subscribers from running', () => {
	const observations = makeObservations();
	let delivered = 0;
	observations.subscribeApiObservations(() => {
		throw new Error('subscriber failure');
	});
	observations.subscribeApiObservations(() => delivered++);
	const request = new Request('https://coincraft.test/api/summary');
	observations.setApiObservationEpoch(6);
	observations.trackApiRequest(request);
	observations.setApiObservationEpoch(7);
	assert.doesNotThrow(() => observations.publishApiObservation(request, 'success', 200));
	assert.equal(delivered, 1);
	assert.equal(observations.failures.length, 1);
});
