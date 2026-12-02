import { ApiError, client, ok } from './api.ts';
import { setApiObservationEpoch, subscribeApiObservations, type ApiObservation } from './api-observations.ts';

export type ConnectionState = 'checking' | 'online' | 'offline' | 'serverUnavailable' | 'signInRequired' | 'unconfirmed';
export type AuthReachability = 'loaded' | 'unconfirmed' | 'offline' | 'serverUnavailable' | 'signInRequired';
export type AuthCheck = (signal: AbortSignal) => Promise<AuthReachability>;

export const connectivity = $state({
	status: 'checking' as ConnectionState,
	checking: false,
	dialogOpen: false,
	/** Non-zero flags an unstable connection (shown only while online): drops in the window at the latest one. */
	unstableDrops: 0
});

const retryDelays = [500, 1500];
const timeoutMs = 3500;
const visiblePollMs = 10_000;
const dropWindowMs = 600_000;
const dropsForUnstable = 3;
let drops: number[] = [];
let stableTimer: ReturnType<typeof setTimeout> | undefined;
let settledStatus: ConnectionState = 'checking';
let manualCheck = false;
let dropArmed = false;
let outageCounted = false;
let healthState: 'checking' | 'online' | 'offline' | 'serverUnavailable' | 'unconfirmed' = 'checking';
let authState: AuthReachability | 'checking' = 'checking';
let transportState: 'offline' | 'serverUnavailable' | null = null;
let failedPath: string | null = null;
let recoveredPath: string | null = null; // its outage already got a recovery and it has not answered since
let activeCheck: Promise<void> | null = null;
let controller: AbortController | null = null;
let hintTimer: ReturnType<typeof setTimeout> | undefined;
let retryTimer: ReturnType<typeof setTimeout> | undefined;
let retryCount = 0;
let lastCheckAt = 0;
let lastAuthCheckAt = 0;
let generation = 0;
let dialogOpener: HTMLElement | null = null;
let sessionEpoch = 0;
const sessionCancellations = new Set<() => void>();
const connectivityCleanups = new Set<() => void>();
const apiRecoveryOwners = new Set<{ epoch: number; recover: (epoch: number, profileLoaded: boolean) => void }>();
setApiObservationEpoch(sessionEpoch);
const PROFILE_REQUIRED_KEY = 'coincraft.profile-required';
let profileRequiredAfterLogin = (() => {
	try {
		return sessionStorage.getItem(PROFILE_REQUIRED_KEY) === 'true';
	} catch {
		return false;
	}
})();

export function requireServerProfile() {
	profileRequiredAfterLogin = true;
	try {
		sessionStorage.setItem(PROFILE_REQUIRED_KEY, 'true');
	} catch {
		// The in-memory guard still protects this page when session storage is unavailable.
	}
}

export function serverProfileRequired() {
	return profileRequiredAfterLogin;
}

function acceptServerProfile() {
	profileRequiredAfterLogin = false;
	try {
		sessionStorage.removeItem(PROFILE_REQUIRED_KEY);
	} catch {
		// The in-memory state remains authoritative for this page.
	}
}

function updateStatus() {
	if (healthState === 'serverUnavailable' || authState === 'serverUnavailable' || transportState === 'serverUnavailable') connectivity.status = 'serverUnavailable';
	else if (authState === 'signInRequired') connectivity.status = 'signInRequired';
	else if (authState === 'unconfirmed' || healthState === 'unconfirmed') connectivity.status = 'unconfirmed';
	else if (healthState === 'offline' || authState === 'offline' || transportState === 'offline') connectivity.status = 'offline';
	else if (healthState === 'online' && authState === 'loaded') connectivity.status = 'online';
	else connectivity.status = 'checking';
	trackDrops();
}

// Module state on purpose: it survives page navigation (which restarts the probes) and is lost on reload.
// One drop per outage. An `offline` event while navigator.onLine is false is a real loss and counts at once (a quick
// reconnect would otherwise hide the drop from the probe); a failed request or a spurious event only arms a drop, counted once a failing health
// probe confirms it, so a stray failed request that heals by itself is not a drop. `outageCounted` keeps one
// outage from counting twice; it clears when the outage ends.
function trackDrops() {
	const status = connectivity.status;
	if (status === 'checking') return;
	const down = status === 'offline' || status === 'serverUnavailable';
	if (down && settledStatus === 'online' && !manualCheck) dropArmed = true;
	else if (!down) dropArmed = false;
	if (status === 'online' && settledStatus !== 'online') outageCounted = false;
	settledStatus = status;
	if (!dropArmed || (healthState !== 'offline' && healthState !== 'serverUnavailable')) return;
	dropArmed = false;
	recordDrop();
}

function recordDrop() {
	if (outageCounted) return;
	outageCounted = true;
	const now = Date.now();
	drops = [...drops.filter((at) => now - at < dropWindowMs), now];
	// Once flagged, any further drop keeps the flag and restarts the countdown.
	if (drops.length >= dropsForUnstable || connectivity.unstableDrops) connectivity.unstableDrops = drops.length;
	if (stableTimer) clearTimeout(stableTimer);
	stableTimer = setTimeout(resetDrops, dropWindowMs);
}

function resetDrops() {
	if (stableTimer) clearTimeout(stableTimer);
	stableTimer = undefined;
	drops = [];
	dropArmed = outageCounted = false;
	connectivity.unstableDrops = 0;
}

export function currentSessionEpoch() {
	return sessionEpoch;
}

export function isCurrentSession(epoch: number) {
	return sessionEpoch === epoch;
}

export function canContinueRecovery(epoch: number, apiProven: boolean, navigatorOnline: boolean) {
	return isCurrentSession(epoch) && (apiProven || navigatorOnline);
}

export function registerSessionCancellation(cancel: () => void) {
	sessionCancellations.add(cancel);
	return () => sessionCancellations.delete(cancel);
}

export function registerApiRecovery(recover: (epoch: number, profileLoaded: boolean) => void) {
	const owner = { epoch: sessionEpoch, recover };
	apiRecoveryOwners.add(owner);
	return () => apiRecoveryOwners.delete(owner);
}

export function invalidateConnectionSession() {
	sessionEpoch++;
	setApiObservationEpoch(sessionEpoch);
	for (const stop of [...connectivityCleanups]) stop();
	for (const cancel of sessionCancellations) cancel();
	sessionCancellations.clear();
	generation++;
	controller?.abort();
	controller = null;
	activeCheck = null;
	cancelRetry();
	if (hintTimer) clearTimeout(hintTimer);
	hintTimer = undefined;
	retryCount = 0;
	healthState = 'checking';
	authState = 'checking';
	transportState = null;
	failedPath = recoveredPath = null;
	lastCheckAt = 0;
	lastAuthCheckAt = 0;
	connectivity.status = settledStatus = 'checking';
	connectivity.checking = manualCheck = false;
	resetDrops();
	resetConnectionDialog();
}

function observeApi(observation: ApiObservation) {
	if (!isCurrentSession(observation.epoch)) return;
	const isHealthGet = observation.method === 'GET' && observation.path === '/api/health';
	if (observation.outcome === 'transportError') {
		failedPath = observation.path;
		transportState = 'offline';
		updateStatus();
		return;
	}
	if (observation.outcome === 'httpError') {
		if (isHealthGet && observation.status !== undefined && (observation.status >= 500 || observation.status === 404)) {
			healthState = 'serverUnavailable';
			updateStatus();
		} else if (isHealthGet && observation.status !== undefined && observation.status >= 400) {
			healthState = 'unconfirmed';
			updateStatus();
		} else if (!isHealthGet && observation.status !== undefined && observation.status >= 500) {
			failedPath = observation.path;
			transportState = 'serverUnavailable';
			updateStatus();
		}
		return;
	}
	if (isHealthGet) return;
	const wasUnavailable = transportState !== null;
	transportState = null;
	updateStatus();
	if (observation.path === recoveredPath) recoveredPath = null;
	// Recovery refetches the page: an endpoint that keeps failing while others answer would loop forever.
	if (wasUnavailable && connectivity.status === 'online' && failedPath !== recoveredPath) {
		recoveredPath = failedPath === observation.path ? null : failedPath;
		for (const owner of apiRecoveryOwners) {
			if (!isCurrentSession(owner.epoch)) continue;
			try {
				owner.recover(owner.epoch, false);
			} catch (error) {
				console.error('API recovery handler failed', error);
			}
		}
	}
}

function stateForError(error: unknown): AuthReachability {
	if (error instanceof ApiError && error.status >= 500) return 'serverUnavailable';
	if (error instanceof ApiError && (error.status === 401 || error.status === 403)) return 'signInRequired';
	if (error instanceof ApiError && error.status >= 400) return 'unconfirmed';
	return 'offline';
}

function healthStateForError(error: unknown): Exclude<typeof healthState, 'checking' | 'online'> {
	if (error instanceof ApiError && error.status === 404) return 'serverUnavailable';
	if (error instanceof ApiError && error.status >= 500) return 'serverUnavailable';
	if (error instanceof ApiError && error.status >= 400) return 'unconfirmed';
	return 'offline';
}

function scheduleRetry(authCheck: AuthCheck, silent = false) {
	if (document.visibilityState !== 'visible' || retryCount >= retryDelays.length || retryTimer) return;
	const delay = retryDelays[retryCount++];
	retryTimer = setTimeout(() => {
		retryTimer = undefined;
		void probe(authCheck, false, silent);
	}, delay);
}

function cancelRetry() {
	if (retryTimer) clearTimeout(retryTimer);
	retryTimer = undefined;
	retryCount = 0;
}

export function reportAuthentication(result: AuthReachability) {
	authState = result;
	lastAuthCheckAt = Date.now();
	if (result === 'loaded') acceptServerProfile();
	updateStatus();
	if (result === 'loaded' && healthState === 'online') cancelRetry();
}

function scheduleProbe(authCheck: AuthCheck, silent = false) {
	if (hintTimer) clearTimeout(hintTimer);
	hintTimer = setTimeout(() => {
		hintTimer = undefined;
		void probe(authCheck, false, silent);
	}, 150);
}

export function hintConnectivity(authCheck: AuthCheck) {
	scheduleProbe(authCheck);
}

export function probe(authCheck: AuthCheck, manual = false, silent = false): Promise<void> {
	if (activeCheck) return activeCheck;
	const recentAuth: AuthReachability | null = authState === 'checking' ? null : authState;
	const useRecentAuth =
		(silent && recentAuth !== null && recentAuth !== 'offline' && recentAuth !== 'serverUnavailable') ||
		(recentAuth === 'loaded' && Date.now() - lastAuthCheckAt < 5000 && (!manual || connectivity.status === 'unconfirmed'));
	if (manual) cancelRetry();
	else if (retryTimer) {
		clearTimeout(retryTimer);
		retryTimer = undefined;
	}

	const run = ++generation;
	const abortController = new AbortController();
	controller = abortController;
	const healthWasUnavailable =
		healthState === 'offline' || healthState === 'serverUnavailable' || transportState !== null;
	if (!silent) healthState = 'checking';
	if (!useRecentAuth) authState = 'checking';
	connectivity.checking = true;
	manualCheck = manual;
	if (!silent) updateStatus();
	const timeout = setTimeout(() => abortController.abort(), timeoutMs);

	let request!: Promise<void>;
	request = (async () => {
		try {
			const [healthResult, authResult] = await Promise.allSettled([
				ok(client.GET('/health', { signal: abortController.signal })),
				useRecentAuth && recentAuth ? Promise.resolve(recentAuth) : authCheck(abortController.signal)
			]);
			if (run !== generation) return;

			if (healthResult.status === 'fulfilled') {
				healthState = healthResult.value.status === 'ok' && healthResult.value.db === 'ok' ? 'online' : 'serverUnavailable';
			} else {
				healthState = healthStateForError(healthResult.reason);
			}
			authState = authResult.status === 'fulfilled' ? authResult.value : stateForError(authResult.reason);
			if (!useRecentAuth) lastAuthCheckAt = Date.now();
			const healthRecovered =
				healthWasUnavailable &&
				healthResult.status === 'fulfilled' &&
				healthResult.value.status === 'ok' &&
				healthResult.value.db === 'ok';
			const profileLoaded = !useRecentAuth && authResult.status === 'fulfilled' && authResult.value === 'loaded';
			if (healthResult.status === 'fulfilled' && healthResult.value.status === 'ok' && healthResult.value.db === 'ok') {
				transportState = null;
			}
			updateStatus();
			if (healthRecovered && connectivity.status === 'online') {
				for (const owner of apiRecoveryOwners) {
					if (!isCurrentSession(owner.epoch)) continue;
					try {
						owner.recover(owner.epoch, profileLoaded);
					} catch (error) {
						console.error('API recovery handler failed', error);
					}
				}
			}
			lastCheckAt = Date.now();

			if (connectivity.status === 'online' || connectivity.status === 'signInRequired') cancelRetry();
			else scheduleRetry(authCheck, silent);
		} finally {
			clearTimeout(timeout);
			if (controller === abortController) controller = null;
			if (activeCheck === request) {
				activeCheck = null;
				connectivity.checking = manualCheck = false;
			}
		}
	})();
	activeCheck = request;
	return request;
}

export function startConnectivity(authCheck: AuthCheck) {
	const queueProbe = (silent = false) => {
		if (document.visibilityState === 'visible') scheduleProbe(authCheck, silent);
	};
	const onOnline = () => {
		outageCounted = false;
		queueProbe();
	};
	const onOffline = () => {
		if (!manualCheck && (settledStatus === 'online' || dropArmed)) {
			if (navigator.onLine === false) {
				dropArmed = false;
				recordDrop();
			} else dropArmed = true;
		}
		queueProbe();
	};
	const onVisible = () => {
		if (document.visibilityState === 'visible') {
			startPolling();
			queueProbe();
		} else {
			stopPolling();
			cancelRetry();
			if (hintTimer) clearTimeout(hintTimer);
			hintTimer = undefined;
		}
	};
	const onPageShow = () => queueProbe();
	let pollTimer: ReturnType<typeof setInterval> | undefined;
	let stopped = false;
	const stopPolling = () => {
		if (pollTimer) clearInterval(pollTimer);
		pollTimer = undefined;
	};
	const startPolling = () => {
		if (!pollTimer && document.visibilityState === 'visible') {
			pollTimer = setInterval(() => queueProbe(true), visiblePollMs);
		}
	};
	window.addEventListener('online', onOnline);
	window.addEventListener('offline', onOffline);
	window.addEventListener('pageshow', onPageShow);
	document.addEventListener('visibilitychange', onVisible);
	const unsubscribeObservations = subscribeApiObservations(observeApi);

	if (document.visibilityState === 'visible' && (connectivity.status === 'checking' || Date.now() - lastCheckAt > 30_000)) void probe(authCheck);
	startPolling();

	const stop = () => {
		if (stopped) return;
		stopped = true;
		stopPolling();
		window.removeEventListener('online', onOnline);
		window.removeEventListener('offline', onOffline);
		window.removeEventListener('pageshow', onPageShow);
		document.removeEventListener('visibilitychange', onVisible);
		unsubscribeObservations();
		if (hintTimer) clearTimeout(hintTimer);
		hintTimer = undefined;
		cancelRetry();
		generation++;
		controller?.abort();
		controller = null;
		activeCheck = null;
		connectivity.checking = manualCheck = false;
		connectivityCleanups.delete(stop);
	};
	connectivityCleanups.add(stop);
	return stop;
}

export function retryConnectivity(authCheck: AuthCheck) {
	if (activeCheck && connectivity.status !== 'checking') return activeCheck.then(() => probe(authCheck, true));
	return probe(authCheck, true);
}

export function openConnectionDialog(opener: HTMLElement) {
	dialogOpener = opener;
	connectivity.dialogOpen = true;
}

export function closeConnectionDialog() {
	connectivity.dialogOpen = false;
}

export function restoreConnectionFocus() {
	const opener = dialogOpener;
	dialogOpener = null;
	if (opener?.isConnected) opener.focus();
}

export function resetConnectionDialog() {
	connectivity.dialogOpen = false;
	dialogOpener = null;
}
