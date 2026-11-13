import { client, codeOf, ok, type Schemas } from './api';
import { period, rangeQuery } from './period.svelte';

export const summary = $state<{ data: Schemas['SummaryOut'] | null; error: string | null }>({ data: null, error: null });
let latest = 0,
	shown = '';

/** Drops the previous user's figures; the signed-out pages call it so nobody sees them after switching accounts. */
export function resetSummary() {
	latest++;
	shown = '';
	Object.assign(summary, { data: null, error: null });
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
		Object.assign(summary, { data, error: null });
		shown = key;
	} catch (err) {
		if (mine !== latest) return;
		Object.assign(summary, { data: null, error: codeOf(err) });
		shown = '';
	}
}
