import { ApiError, client, ok } from './api.ts';

export type ConnectionState = 'checking' | 'online' | 'offline' | 'serverUnavailable' | 'signInRequired' | 'unconfirmed';
export type AuthReachability = 'loaded' | 'unconfirmed' | 'offline' | 'serverUnavailable' | 'signInRequired';
export type AuthCheck = (signal: AbortSignal) => Promise<AuthReachability>;

export const connectivity = $state({
	status: 'checking' as ConnectionState,
	checking: false,
	dialogOpen: false
});

const retryDelays = [500, 1500];
const timeoutMs = 3500;
let healthState: 'checking' | 'online' | 'offline' | 'serverUnavailable' | 'unconfirmed' = 'checking';
let authState: AuthReachability | 'checking' = 'checking';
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

function updateStatus() {
	if (healthState === 'serverUnavailable' || authState === 'serverUnavailable') connectivity.status = 'serverUnavailable';
	else if (authState === 'signInRequired') connectivity.status = 'signInRequired';
	else if (authState === 'unconfirmed' || healthState === 'unconfirmed') connectivity.status = 'unconfirmed';
	else if (healthState === 'offline' || authState === 'offline') connectivity.status = 'offline';
	else if (healthState === 'online' && authState === 'loaded') connectivity.status = 'online';
	else connectivity.status = 'checking';
}

export function currentSessionEpoch() {
	return sessionEpoch;
}

export function isCurrentSession(epoch: number) {
	return sessionEpoch === epoch;
}

export function registerSessionCancellation(cancel: () => void) {
	sessionCancellations.add(cancel);
	return () => sessionCancellations.delete(cancel);
}

export function invalidateConnectionSession() {
	sessionEpoch++;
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
	lastCheckAt = 0;
	lastAuthCheckAt = 0;
	connectivity.status = 'checking';
	connectivity.checking = false;
	resetConnectionDialog();
}

function stateForError(error: unknown): AuthReachability {
	if (error instanceof ApiError && error.status >= 500) return 'serverUnavailable';
	if (error instanceof ApiError && (error.status === 401 || error.status === 403)) return 'signInRequired';
	if (error instanceof ApiError && error.status >= 400) return 'unconfirmed';
	return 'offline';
}

function healthStateForError(error: unknown): Exclude<typeof healthState, 'checking' | 'online'> {
	if (error instanceof ApiError && error.status >= 500) return 'serverUnavailable';
	if (error instanceof ApiError && error.status >= 400) return 'unconfirmed';
	return 'offline';
}

function scheduleRetry(authCheck: AuthCheck) {
	if (retryCount >= retryDelays.length || retryTimer) return;
	const delay = retryDelays[retryCount++];
	retryTimer = setTimeout(() => {
		retryTimer = undefined;
		void probe(authCheck);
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
	updateStatus();
	if (result === 'loaded' && healthState === 'online') cancelRetry();
}

function scheduleProbe(authCheck: AuthCheck) {
	if (hintTimer) clearTimeout(hintTimer);
	hintTimer = setTimeout(() => {
		hintTimer = undefined;
		void probe(authCheck);
	}, 150);
}

export function hintConnectivity(authCheck: AuthCheck) {
	scheduleProbe(authCheck);
}

export function probe(authCheck: AuthCheck, manual = false): Promise<void> {
	if (activeCheck) return activeCheck;
	const recentAuth: AuthReachability | null = authState === 'checking' ? null : authState;
	const useRecentAuth = recentAuth === 'loaded' && Date.now() - lastAuthCheckAt < 5000 && (!manual || connectivity.status === 'unconfirmed');
	if (manual) cancelRetry();
	else if (retryTimer) {
		clearTimeout(retryTimer);
		retryTimer = undefined;
	}

	const run = ++generation;
	const abortController = new AbortController();
	controller = abortController;
	healthState = 'checking';
	if (!useRecentAuth) authState = 'checking';
	connectivity.checking = true;
	updateStatus();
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
			updateStatus();
			lastCheckAt = Date.now();

			if (connectivity.status === 'online' || connectivity.status === 'signInRequired') cancelRetry();
			else scheduleRetry(authCheck);
		} finally {
			clearTimeout(timeout);
			if (controller === abortController) controller = null;
			if (activeCheck === request) {
				activeCheck = null;
				connectivity.checking = false;
			}
		}
	})();
	activeCheck = request;
	return request;
}

export function startConnectivity(authCheck: AuthCheck) {
	const queueProbe = () => scheduleProbe(authCheck);
	const onVisible = () => {
		if (document.visibilityState === 'visible') queueProbe();
	};
	window.addEventListener('online', queueProbe);
	window.addEventListener('offline', queueProbe);
	document.addEventListener('visibilitychange', onVisible);

	if (connectivity.status === 'checking' || Date.now() - lastCheckAt > 30_000) void probe(authCheck);

	return () => {
		window.removeEventListener('online', queueProbe);
		window.removeEventListener('offline', queueProbe);
		document.removeEventListener('visibilitychange', onVisible);
		if (hintTimer) clearTimeout(hintTimer);
		hintTimer = undefined;
		cancelRetry();
		generation++;
		controller?.abort();
		controller = null;
		activeCheck = null;
		connectivity.checking = false;
	};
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
