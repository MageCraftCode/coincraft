import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { stripTypeScriptTypes } from 'node:module';
import test from 'node:test';
import vm from 'node:vm';

const source = await readFile(new URL('../src/lib/connectivity.svelte.ts', import.meta.url), 'utf8');

function makeClock() {
	let now = 0;
	let nextId = 0;
	const timers = new Map();
	return {
		now: () => now,
		setTimeout(callback, delay) {
			const id = ++nextId;
			timers.set(id, { callback, at: now + delay, interval: 0 });
			return id;
		},
		clearTimeout(id) {
			timers.delete(id);
		},
		setInterval(callback, delay) {
			const id = ++nextId;
			timers.set(id, { callback, at: now + delay, interval: delay });
			return id;
		},
		clearInterval(id) {
			timers.delete(id);
		},
		async tick(milliseconds) {
			const target = now + milliseconds;
			while (true) {
				const next = [...timers.entries()].sort((a, b) => a[1].at - b[1].at)[0];
				if (!next || next[1].at > target) break;
				const [id, timer] = next;
				now = timer.at;
				if (timer.interval) timer.at += timer.interval;
				else timers.delete(id);
				timer.callback();
				await flush();
			}
			now = target;
			await flush();
		},
		size: () => timers.size
	};
}

async function flush() {
	for (let i = 0; i < 8; i++) await Promise.resolve();
}

function makeTarget() {
	const listeners = new Map();
	return {
		addEventListener(type, listener) {
			if (!listeners.has(type)) listeners.set(type, new Set());
			listeners.get(type).add(listener);
		},
		removeEventListener(type, listener) {
			listeners.get(type)?.delete(listener);
		},
		dispatch(type) {
			for (const listener of listeners.get(type) ?? []) listener();
		},
		listeners
	};
}

function makeConnectivity({ health = async () => ({ status: 'ok', db: 'ok' }) } = {}) {
	const clock = makeClock();
	const window = makeTarget();
	const document = Object.assign(makeTarget(), { visibilityState: 'visible' });
	let healthRequests = 0;
	let observationListener = () => {};
	let apiEpoch = 0;
	const signals = [];
	const navigator = { onLine: true };
	const context = {
		navigator,
		$state: (value) => value,
		ApiError: class ApiError extends Error {
			constructor(status, code) {
				super(code);
				this.status = status;
				this.code = code;
			}
		},
		client: {
			GET(path, { signal }) {
				assert.equal(path, '/health');
				healthRequests++;
				signals.push(signal);
				return Promise.resolve(health(signal)).then((data) => ({ data }));
			}
		},
		ok: async (request) => (await request).data,
		apiObservation: {
			subscribeApiObservations(listener) {
				observationListener = listener;
				return () => {};
			},
			setApiObservationEpoch(epoch) {
				apiEpoch = epoch;
			}
		},
		window,
		document,
		Date: { now: clock.now },
		setTimeout: clock.setTimeout,
		clearTimeout: clock.clearTimeout,
		setInterval: clock.setInterval,
		clearInterval: clock.clearInterval,
		AbortController,
		Promise
	};
	const code = source
		.replace("import { ApiError, client, ok } from './api.ts';", 'const { ApiError, client, ok } = globalThis;')
		.replace(/import \{[^}]+\} from '\.\/api-observations\.ts';/, 'const { subscribeApiObservations, setApiObservationEpoch } = globalThis.apiObservation;')
		.replaceAll('export ', '');
	vm.runInNewContext(
		`${stripTypeScriptTypes(code, { mode: 'strip' })}\nglobalThis.exports = { connectivity, startConnectivity, invalidateConnectionSession, reportAuthentication, registerApiRecovery, canContinueRecovery, probe, retryConnectivity };`,
		context,
		{ filename: 'connectivity.svelte.ts' }
	);
	return {
		...context.exports,
		ApiError: context.ApiError,
		clock,
		window,
		document,
		navigator,
		get healthRequests() { return healthRequests; },
		get apiEpoch() { return apiEpoch; },
		emitObservation: (observation) => observationListener(observation),
		signals
	};
}

test('visible health observation detects outage without navigator events', async () => {
	let unavailable = false;
	const probe = makeConnectivity({ health: async () => unavailable ? { status: 'degraded', db: 'down' } : { status: 'ok', db: 'ok' } });
	const stop = probe.startConnectivity(async () => 'loaded');
	await flush();
	assert.equal(probe.connectivity.status, 'online');
	unavailable = true;
	await probe.clock.tick(10_150);
	assert.equal(probe.healthRequests, 2);
	assert.equal(probe.connectivity.status, 'serverUnavailable');
	stop();
});

test('periodic health probes do not flicker a confirmed status to checking', async () => {
	let release;
	let held = false;
	const probe = makeConnectivity({
		health: async () => {
			if (probe.healthRequests === 2) {
				held = true;
				await new Promise((resolve) => (release = resolve));
			}
			return { status: 'ok', db: 'ok' };
		}
	});
	const stop = probe.startConnectivity(async () => 'loaded');
	await flush();
	await probe.clock.tick(10_150);
	assert.equal(held, true);
	assert.equal(probe.connectivity.status, 'online');
	release();
	await flush();
	assert.equal(probe.connectivity.status, 'online');
	stop();
});

test('polling pauses while hidden, resumes on visibility, and stops on teardown', async () => {
	const probe = makeConnectivity();
	const stop = probe.startConnectivity(async () => 'loaded');
	await flush();
	probe.document.visibilityState = 'hidden';
	probe.document.dispatch('visibilitychange');
	await probe.clock.tick(20_000);
	assert.equal(probe.healthRequests, 1);
	probe.document.visibilityState = 'visible';
	probe.document.dispatch('visibilitychange');
	await probe.clock.tick(150);
	assert.equal(probe.healthRequests, 2);
	stop();
	const pendingTimers = probe.clock.size();
	await probe.clock.tick(30_000);
	assert.equal(probe.healthRequests, 2);
	assert.equal(probe.clock.size(), 0);
	assert.ok(pendingTimers >= 0);
});

test('pageshow and simultaneous foreground hints coalesce to one probe', async () => {
	const probe = makeConnectivity();
	const stop = probe.startConnectivity(async () => 'loaded');
	await flush();
	probe.window.dispatch('pageshow');
	probe.window.dispatch('online');
	probe.document.dispatch('visibilitychange');
	await probe.clock.tick(150);
	assert.equal(probe.healthRequests, 2);
	stop();
});

test('session invalidation aborts the in-flight health request', async () => {
	let release;
	const probe = makeConnectivity({
		health: (signal) => new Promise((resolve, reject) => {
			release = resolve;
			signal.addEventListener('abort', () => reject(new DOMException('Aborted', 'AbortError')), { once: true });
		})
	});
	const stop = probe.startConnectivity(async () => 'loaded');
	assert.equal(probe.signals[0].aborted, false);
	probe.invalidateConnectionSession();
	assert.equal(probe.signals[0].aborted, true);
	assert.equal(probe.apiEpoch, 1);
	probe.emitObservation({ epoch: 0, path: '/api/entries', method: 'GET', outcome: 'success', status: 200 });
	assert.equal(probe.connectivity.status, 'checking');
	release({ status: 'ok', db: 'ok' });
	await flush();
	stop();
});

test('health request times out after 3.5 seconds and settles to a finite status', async () => {
	const probe = makeConnectivity({
		health: (signal) => new Promise((_, reject) => {
			signal.addEventListener('abort', () => reject(new DOMException('Aborted', 'AbortError')), { once: true });
		})
	});
	const stop = probe.startConnectivity(async () => 'loaded');
	await flush();
	assert.equal(probe.connectivity.status, 'checking');
	assert.equal(probe.signals[0].aborted, false);
	await probe.clock.tick(3499);
	assert.equal(probe.connectivity.status, 'checking');
	await probe.clock.tick(1);
	assert.equal(probe.signals[0].aborted, true);
	assert.equal(probe.connectivity.status, 'offline');
	assert.equal(probe.connectivity.checking, false);
	stop();
});

test('the health endpoint 404 is server unavailable but an unrelated API 404 is not', async () => {
	const ordinary = makeConnectivity();
	const ordinaryStop = ordinary.startConnectivity(async () => 'loaded');
	await flush();
	ordinary.emitObservation({ epoch: 0, path: '/api/entries', method: 'GET', outcome: 'httpError', status: 404 });
	assert.equal(ordinary.connectivity.status, 'online');
	ordinary.emitObservation({ epoch: 0, path: '/api/health', method: 'POST', outcome: 'httpError', status: 404 });
	assert.equal(ordinary.connectivity.status, 'online');
	ordinaryStop();

	let healthProbe;
	healthProbe = makeConnectivity({
		health: async () => {
			throw new healthProbe.ApiError(404, 'not_found');
		}
	});
	const healthStop = healthProbe.startConnectivity(async () => 'loaded');
	await flush();
	assert.equal(healthProbe.connectivity.status, 'serverUnavailable');
	healthStop();
});

test('API-proven recovery can proceed when navigator is offline; ordinary recovery cannot', async () => {
	const probe = makeConnectivity();
	assert.equal(probe.canContinueRecovery(0, true, false), true);
	assert.equal(probe.canContinueRecovery(0, false, false), false);
	probe.invalidateConnectionSession();
	assert.equal(probe.canContinueRecovery(0, true, true), false);
});

test('API observations distinguish real transport failures, success, business errors, and stale epochs', async () => {
	const probe = makeConnectivity();
	const stop = probe.startConnectivity(async () => 'loaded');
	await flush();
	assert.equal(probe.connectivity.status, 'online');
	probe.emitObservation({ epoch: 0, path: '/api/entries', method: 'GET', outcome: 'httpError', status: 422 });
	assert.equal(probe.connectivity.status, 'online');
	for (const status of [401, 403, 429]) {
		probe.emitObservation({ epoch: 0, path: '/api/health', method: 'GET', outcome: 'httpError', status });
		assert.equal(probe.connectivity.status, 'unconfirmed');
		probe.emitObservation({ epoch: 0, path: '/api/health', method: 'GET', outcome: 'success', status: 200 });
		assert.equal(probe.connectivity.status, 'unconfirmed');
		await probe.probe(async () => 'loaded', false, true);
		assert.equal(probe.connectivity.status, 'online');
	}
	probe.emitObservation({ epoch: 0, path: '/api/summary', method: 'GET', outcome: 'transportError' });
	assert.equal(probe.connectivity.status, 'offline');
	probe.emitObservation({ epoch: 0, path: '/api/summary', method: 'GET', outcome: 'httpError', status: 422 });
	assert.equal(probe.connectivity.status, 'offline');
	probe.emitObservation({ epoch: -1, path: '/api/summary', method: 'GET', outcome: 'success', status: 200 });
	assert.equal(probe.connectivity.status, 'offline');
	probe.emitObservation({ epoch: 0, path: '/api/summary', method: 'GET', outcome: 'success', status: 200 });
	assert.equal(probe.connectivity.status, 'online');
	probe.reportAuthentication('signInRequired');
	probe.emitObservation({ epoch: 0, path: '/api/summary', method: 'GET', outcome: 'transportError' });
	probe.emitObservation({ epoch: 0, path: '/api/summary', method: 'GET', outcome: 'success', status: 200 });
	assert.equal(probe.connectivity.status, 'signInRequired');
	for (const status of [401, 403, 429]) {
		probe.emitObservation({ epoch: 0, path: '/api/health', method: 'GET', outcome: 'httpError', status });
		assert.equal(probe.connectivity.status, 'signInRequired');
	}
	stop();
});

test('API recovery notifies the Shell recovery owner once after a transport outage', async () => {
	const probe = makeConnectivity();
	const stop = probe.startConnectivity(async () => 'loaded');
	await flush();
	let recoveries = 0;
	let recoveryProfileLoaded;
	const unregister = probe.registerApiRecovery((_epoch, profileLoaded) => {
		recoveries++;
		recoveryProfileLoaded = profileLoaded;
	});
	probe.emitObservation({ epoch: 0, path: '/api/entries', method: 'GET', outcome: 'transportError' });
	assert.equal(probe.connectivity.status, 'offline');
	probe.emitObservation({ epoch: 0, path: '/api/entries', method: 'GET', outcome: 'success', status: 200 });
	assert.equal(probe.connectivity.status, 'online');
	assert.equal(recoveryProfileLoaded, false);
	probe.emitObservation({ epoch: 0, path: '/api/entries', method: 'GET', outcome: 'httpError', status: 503 });
	assert.equal(probe.connectivity.status, 'serverUnavailable');
	probe.emitObservation({ epoch: 0, path: '/api/entries', method: 'GET', outcome: 'success', status: 200 });
	assert.equal(probe.connectivity.status, 'online');
	assert.equal(recoveries, 2);
	assert.equal(recoveryProfileLoaded, false);
	probe.emitObservation({ epoch: 0, path: '/api/entries', method: 'GET', outcome: 'success', status: 200 });
	assert.equal(recoveries, 2);
	probe.invalidateConnectionSession();
	probe.emitObservation({ epoch: 1, path: '/api/entries', method: 'GET', outcome: 'transportError' });
	probe.emitObservation({ epoch: 1, path: '/api/entries', method: 'GET', outcome: 'success', status: 200 });
	assert.equal(recoveries, 2);
	unregister();
	stop();
});

test('ordinary API successes do not erase failed or unconfirmed health verdicts', async () => {
	for (const status of [404, 503, 429]) {
		const probe = makeConnectivity({
			health: async () => {
				throw new probe.ApiError(status, 'health_failed');
			}
		});
		const stop = probe.startConnectivity(async () => 'loaded');
		await flush();
		const expected = status === 429 ? 'unconfirmed' : 'serverUnavailable';
		assert.equal(probe.connectivity.status, expected);
		probe.emitObservation({ epoch: 0, path: '/api/me/summary', method: 'GET', outcome: 'success', status: 200 });
		assert.equal(probe.connectivity.status, expected);
		stop();
	}
});

test('ordinary transport recovery clears only transport failure and notifies once', async () => {
	const probe = makeConnectivity();
	const stop = probe.startConnectivity(async () => 'loaded');
	await flush();
	let recoveries = 0;
	let recoveryProfileLoaded;
	const unregister = probe.registerApiRecovery((_epoch, profileLoaded) => {
		recoveries++;
		recoveryProfileLoaded = profileLoaded;
	});
	probe.emitObservation({ epoch: 0, path: '/api/entries', method: 'GET', outcome: 'transportError' });
	assert.equal(probe.connectivity.status, 'offline');
	probe.emitObservation({ epoch: 0, path: '/api/entries', method: 'GET', outcome: 'success', status: 200 });
	assert.equal(probe.connectivity.status, 'online');
	assert.equal(recoveries, 1);
	probe.reportAuthentication('signInRequired');
	probe.emitObservation({ epoch: 0, path: '/api/entries', method: 'GET', outcome: 'transportError' });
	probe.emitObservation({ epoch: 0, path: '/api/entries', method: 'GET', outcome: 'success', status: 200 });
	assert.equal(probe.connectivity.status, 'signInRequired');
	assert.equal(recoveries, 1);
	unregister();
	stop();
});

test('only a successful validated health probe recovers a degraded health state', async () => {
	let healthy = false;
	const probe = makeConnectivity({
		health: async () => healthy ? { status: 'ok', db: 'ok' } : { status: 'degraded', db: 'down' }
	});
	const stop = probe.startConnectivity(async () => 'loaded');
	await flush();
	assert.equal(probe.connectivity.status, 'serverUnavailable');
	let recoveries = 0;
	let recoveryProfileLoaded;
	const unregister = probe.registerApiRecovery((_epoch, profileLoaded) => {
		recoveries++;
		recoveryProfileLoaded = profileLoaded;
	});
	probe.emitObservation({ epoch: 0, path: '/api/health', method: 'GET', outcome: 'success', status: 200 });
	probe.emitObservation({ epoch: 0, path: '/api/me/summary', method: 'GET', outcome: 'success', status: 200 });
	assert.equal(probe.connectivity.status, 'serverUnavailable');
	assert.equal(recoveries, 0);
	healthy = true;
	await probe.probe(async () => 'loaded', false, true);
	assert.equal(probe.connectivity.status, 'online');
	assert.equal(recoveries, 1);
	assert.equal(recoveryProfileLoaded, false);
	unregister();
	stop();
});

test('validated health recovery tells the Shell when this probe loaded the profile', async () => {
	let healthy = false;
	const probe = makeConnectivity({
		health: async () => healthy ? { status: 'ok', db: 'ok' } : { status: 'degraded', db: 'down' }
	});
	const stop = probe.startConnectivity(async () => 'loaded');
	await flush();
	let recoveredWithProfile;
	const unregister = probe.registerApiRecovery((_epoch, profileLoaded) => {
		recoveredWithProfile = profileLoaded;
	});
	probe.reportAuthentication('offline');
	healthy = true;
	await probe.probe(async () => 'loaded', false, true);
	assert.equal(probe.connectivity.status, 'online');
	assert.equal(recoveredWithProfile, true);
	unregister();
	stop();
});

test('a validated health success recovers after timeout even when authentication was loaded', async () => {
	let healthy = false;
	const probe = makeConnectivity({
		health: (signal) => {
			if (healthy) return Promise.resolve({ status: 'ok', db: 'ok' });
			return new Promise((_, reject) => {
				signal.addEventListener('abort', () => reject(new DOMException('Aborted', 'AbortError')), { once: true });
			});
		}
	});
	const stop = probe.startConnectivity(async () => 'loaded');
	await flush();
	await probe.clock.tick(3500);
	assert.equal(probe.connectivity.status, 'offline');
	let recoveryProfileLoaded;
	const unregister = probe.registerApiRecovery((_epoch, profileLoaded) => {
		recoveryProfileLoaded = profileLoaded;
	});
	healthy = true;
	await probe.retryConnectivity(async () => 'loaded');
	assert.equal(probe.connectivity.status, 'online');
	assert.equal(recoveryProfileLoaded, true);
	unregister();
	stop();
});

test('a health request finishing while hidden schedules no background retry and resumes when visible', async () => {
	let release;
	let healthCount = 0;
	const probe = makeConnectivity({
		health: async () => {
			if (++healthCount === 2) {
				await new Promise((resolve) => (release = resolve));
				throw new probe.ApiError(503, 'unavailable');
			}
			return { status: 'ok', db: 'ok' };
		}
	});
	const stop = probe.startConnectivity(async () => 'loaded');
	await flush();
	await probe.clock.tick(10_150);
	assert.equal(probe.healthRequests, 2);
	probe.document.visibilityState = 'hidden';
	probe.document.dispatch('visibilitychange');
	release();
	await flush();
	assert.equal(probe.connectivity.status, 'serverUnavailable');
	await probe.clock.tick(20_000);
	assert.equal(probe.healthRequests, 2);
	probe.document.visibilityState = 'visible';
	probe.document.dispatch('visibilitychange');
	await probe.clock.tick(150);
	assert.equal(probe.healthRequests, 3);
	stop();
});

test('an endpoint that keeps failing triggers one recovery, not a refetch loop', async () => {
	const probe = makeConnectivity();
	const stop = probe.startConnectivity(async () => 'loaded');
	await flush();
	let recoveries = 0;
	const unregister = probe.registerApiRecovery(() => recoveries++);
	const emit = (path, outcome) => probe.emitObservation({ epoch: 0, path, method: 'GET', outcome, status: outcome === 'success' ? 200 : undefined });
	for (let round = 0; round < 3; round++) {
		emit('/api/entries', 'transportError');
		emit('/api/summary', 'success');
	}
	assert.equal(recoveries, 1);
	emit('/api/entries', 'success');
	emit('/api/entries', 'transportError');
	emit('/api/summary', 'success');
	assert.equal(recoveries, 2, 'once the endpoint answered again, its next outage recovers anew');
	unregister();
	stop();
});

async function dropHarness() {
	let down = false;
	const probe = makeConnectivity({ health: async () => down ? { status: 'degraded', db: 'down' } : { status: 'ok', db: 'ok' } });
	const stop = probe.startConnectivity(async () => 'loaded');
	await flush();
	const set = async (next) => {
		down = next;
		probe.window.dispatch(next ? 'offline' : 'online');
		await probe.clock.tick(150);
		assert.equal(probe.connectivity.status, next ? 'serverUnavailable' : 'online');
	};
	const drop = async () => { await set(true); await set(false); };
	return { probe, stop, set, drop, goDown: () => (down = true) };
}

test('three drops within ten minutes flag the connection until ten minutes after the last one', async () => {
	const { probe, stop, drop } = await dropHarness();
	await drop();
	await drop();
	assert.equal(probe.connectivity.unstableDrops, 0);
	await probe.clock.tick(60_000);
	await drop();
	assert.equal(probe.connectivity.unstableDrops, 3);
	assert.equal(probe.connectivity.status, 'online');
	await probe.clock.tick(599_000);
	assert.equal(probe.connectivity.unstableDrops, 3);
	await probe.clock.tick(1_000);
	assert.equal(probe.connectivity.unstableDrops, 0);
	stop();
});

test('drops further apart than the window never flag, and a later drop restarts the countdown', async () => {
	const { probe, stop, drop } = await dropHarness();
	await drop();
	await probe.clock.tick(300_000);
	await drop();
	await probe.clock.tick(301_000);
	await drop();
	assert.equal(probe.connectivity.unstableDrops, 0);
	await drop();
	assert.equal(probe.connectivity.unstableDrops, 3);
	await probe.clock.tick(590_000);
	await drop();
	assert.equal(probe.connectivity.unstableDrops, 3);
	await probe.clock.tick(599_000);
	assert.notEqual(probe.connectivity.unstableDrops, 0);
	await probe.clock.tick(1_000);
	assert.equal(probe.connectivity.unstableDrops, 0);
	stop();
});

test('manual retries, sign-in states and a new session are not drops', async () => {
	const { probe, stop, set, drop, goDown } = await dropHarness();
	await drop();
	await drop();
	goDown();
	await probe.retryConnectivity(async () => 'loaded');
	assert.equal(probe.connectivity.status, 'serverUnavailable');
	await set(false);
	probe.reportAuthentication('signInRequired');
	await set(true);
	await set(false);
	probe.reportAuthentication('loaded');
	assert.equal(probe.connectivity.unstableDrops, 0);
	await drop();
	assert.equal(probe.connectivity.unstableDrops, 3);
	probe.invalidateConnectionSession();
	assert.equal(probe.connectivity.unstableDrops, 0);
	stop();
});

test('a stray failed request that heals without a failing health probe, or a late one after recovery, is not a drop', async () => {
	const { probe, stop, drop } = await dropHarness();
	await drop();
	await drop();
	for (let i = 0; i < 5; i++) {
		probe.emitObservation({ epoch: 0, path: '/api/entries', method: 'GET', outcome: 'transportError' });
		probe.emitObservation({ epoch: 0, path: '/api/entries', method: 'GET', outcome: 'success', status: 200 });
	}
	assert.equal(probe.connectivity.unstableDrops, 0);
	await drop();
	assert.equal(probe.connectivity.unstableDrops, 3);
	stop();
});

test('a real drop is still counted when a manual probe is the one that confirms it', async () => {
	const { probe, stop, drop, goDown } = await dropHarness();
	await drop();
	await drop();
	probe.emitObservation({ epoch: 0, path: '/api/entries', method: 'GET', outcome: 'transportError' });
	goDown();
	await probe.retryConnectivity(async () => 'loaded');
	assert.equal(probe.connectivity.unstableDrops, 3);
	stop();
});

test('ten quick offline -> online flaps before any probe confirms count ten drops, once each', async () => {
	let down = false;
	const probe = makeConnectivity({ health: async () => down ? { status: 'degraded', db: 'down' } : { status: 'ok', db: 'ok' } });
	const stop = probe.startConnectivity(async () => 'loaded');
	await flush();
	for (let i = 1; i <= 10; i++) {
		probe.navigator.onLine = false;
		probe.window.dispatch('offline');
		probe.navigator.onLine = true;
		probe.window.dispatch('online');
		await probe.clock.tick(150);
		assert.equal(probe.connectivity.unstableDrops, i >= 3 ? i : 0);
	}
	// An outage the offline event already counted does not count again when the probe fails.
	down = true;
	probe.navigator.onLine = false;
	probe.window.dispatch('offline');
	await probe.clock.tick(150);
	assert.equal(probe.connectivity.status, 'serverUnavailable');
	assert.equal(probe.connectivity.unstableDrops, 11);
	stop();
});

test('a transport-error arm followed by a real offline event is exactly one drop', async () => {
	const { probe, stop, drop, goDown } = await dropHarness();
	await drop();
	await drop();
	probe.emitObservation({ epoch: 0, path: '/api/entries', method: 'GET', outcome: 'transportError' });
	goDown();
	probe.navigator.onLine = false;
	probe.window.dispatch('offline');
	await probe.clock.tick(150);
	assert.equal(probe.connectivity.unstableDrops, 3);
	stop();
});

test('a spurious offline event while the network is up and the probe is healthy is not a drop', async () => {
	const { probe, stop, drop } = await dropHarness();
	await drop();
	await drop();
	for (let i = 0; i < 3; i++) {
		probe.window.dispatch('offline');
		probe.window.dispatch('online');
		await probe.clock.tick(150);
	}
	assert.equal(probe.connectivity.unstableDrops, 0);
	assert.equal(probe.connectivity.status, 'online');
	stop();
});
