import { ApiError, client, codeOf, ok, type Schemas } from './api';
import { period, rangeQuery } from './period.svelte';
import { me } from './me.svelte';
import { connectivity } from './connectivity.svelte.ts';
import { cachedSnapshot } from './offline/repository.ts';
import { offlineState } from './offline/state.svelte.ts';

export const summary = $state<{ data: Schemas['SummaryOut'] | null; error: string | null; cachedAt: string | null }>({ data: null, error: null, cachedAt: null });
let latest = 0,
	shown = '';

/** Drops the previous user's figures; the signed-out pages call it so nobody sees them after switching accounts. */
export function resetSummary() {
	latest++;
	shown = '';
	Object.assign(summary, { data: null, error: null, cachedAt: null });
}

/** Reads the period synchronously, so calling it inside an `$effect` re-runs it when the period changes. */
export async function loadSummary(): Promise<void> {
	if (!period.month && !period.from) return;
	const mine = ++latest;
	const query = rangeQuery();
	const key = JSON.stringify(query);
	// Another period or selection: the old figures must not stay on screen while this loads or if it fails.
	if (key !== shown) summary.data = null;
	try {
		const data = await ok(client.GET('/summary', { params: { query } }));
		if (mine !== latest) return;
		Object.assign(summary, { data, error: null, cachedAt: null });
		shown = key;
	} catch (err) {
		if (mine !== latest) return;
		const canReadCache = !(err instanceof ApiError && err.status < 500);
		if (canReadCache && me.id) {
			try {
				const cached = await cachedSnapshot(me.id, query);
				if (mine !== latest) return;
				if (cached) {
					Object.assign(summary, {
						data: cached.summary,
						error: cached.summary ? null : 'offline_summary_unavailable',
						cachedAt: cached.capturedAt
					});
					shown = key;
					return;
				}
			} catch (storageError) {
				offlineState.error = 'storage';
				console.error('Offline summary read failed', storageError);
			}
		}
		const unavailable = typeof navigator !== 'undefined' && (!navigator.onLine || connectivity.status === 'offline' || connectivity.status === 'serverUnavailable');
		Object.assign(summary, { data: null, error: unavailable ? 'offline_not_downloaded' : codeOf(err), cachedAt: null });
		shown = '';
	}
}
