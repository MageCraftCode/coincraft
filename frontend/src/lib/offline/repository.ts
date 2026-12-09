import { ApiError, client, ok, type Schemas } from '../api.ts';
import { currentSessionEpoch, isCurrentSession } from '../connectivity.svelte.ts';
import { localInputNow } from '../date.ts';
import { labelOf, periodBounds, rollingLabels } from '../periodMath.ts';
import { activateOnlineProfile, activeOfflineProfile, beginRefresh, clearActiveOfflineUser, clearOfflineUser, disableOffline, enableOffline, failRefresh, offlinePreference, offlineProfileFor, offlineRevision, publishSnapshots, purgeOfflineSnapshots, readCoverage, readSnapshot, reconcileCachedAccounts } from './db.ts';
import { isPlannedNow } from './time.ts';
import { clearOfflineState, offlineState, setOfflineState } from './state.svelte.ts';
import { offlineAccount, offlineCategory, offlineEntry, offlineProfile, offlineTag, snapshotKey, type CachedOfflineSnapshot, type OfflineCoverage, type OfflinePreference, type OfflineProfile, type OfflineSnapshot } from './types.ts';

type RangeQuery = { month?: string; from?: string; to?: string; exclude?: string; include_planned?: boolean };
let activeRefresh: Promise<boolean> | null = null;

const stamp = () => new Date().toISOString();

export async function activateServerProfile(profile: Schemas['MeOut'], epoch = currentSessionEpoch()): Promise<boolean> {
	if (!isCurrentSession(epoch)) return false;
	const cached = offlineProfile(profile);
	const enabled = await activateOnlineProfile(cached, () => isCurrentSession(epoch));
	if (!isCurrentSession(epoch)) return false;
	const [preference, storedProfile, coverage] = await Promise.all([offlinePreference(profile.id), offlineProfileFor(profile.id), readCoverage(profile.id)]);
	if (!isCurrentSession(epoch)) return false;
	setOfflineState(profile.id, preference, coverage, storedProfile ?? null);
	return enabled;
}

export async function preparedOfflineProfile(): Promise<OfflineProfile | null> {
	const profile = await activeOfflineProfile();
	if (!profile) {
		clearOfflineState();
		return null;
	}
	const [preference, coverage] = await Promise.all([offlinePreference(profile.userId), readCoverage(profile.userId)]);
	setOfflineState(profile.userId, preference, coverage, profile);
	return profile;
}

export async function optIntoOffline(profile: Schemas['MeOut']): Promise<OfflinePreference['persistence']> {
	const prepared = offlineProfile(profile);
	const persistence = await enableOffline(prepared);
	const [preference, coverage] = await Promise.all([offlinePreference(profile.id), readCoverage(profile.id)]);
	setOfflineState(profile.id, preference, coverage, prepared);
	return persistence;
}

export async function optOutOfOffline(userId: string): Promise<void> {
	await disableOffline(userId);
	clearOfflineState();
}

export async function clearOfflineOnSignOut(userId?: string): Promise<void> {
	if (userId) await clearOfflineUser(userId);
	await clearActiveOfflineUser();
	clearOfflineState();
}

export async function refreshRollingOffline(profile: OfflineProfile): Promise<boolean> {
	if (activeRefresh) return activeRefresh;
	const coverage = await readCoverage(profile.userId);
	const labels = rollingLabels(localInputNow(profile.timezone).slice(0, 10), profile.month_start_day);
	const retainedExtras = (coverage?.ranges ?? []).filter((range) => range.kind === 'extra').map((range) => labelOf(range.from, profile.month_start_day));
	labels.push(...retainedExtras.filter((label) => !labels.includes(label)));
	return refreshRanges(profile, labels, 'rolling', true);
}

export async function downloadOfflineMonth(profile: OfflineProfile, month: string): Promise<boolean> {
	return refreshRanges(profile, [month], 'extra', false);
}

async function refreshRanges(profile: OfflineProfile, labels: string[], kind: OfflineSnapshot['kind'], replaceRolling: boolean): Promise<boolean> {
	const userId = profile.userId;
	if (!offlineState.enabled || offlineState.userId !== userId || !navigator.onLine) return false;
	const epoch = currentSessionEpoch();
	const revision = offlineRevision();
	const startedAt = stamp();
	offlineState.refreshing = true;
	offlineState.error = '';
	let failureType: OfflineCoverage['lastError'] = 'storage';
	activeRefresh = (async () => {
		try {
			await beginRefresh(userId, startedAt);
			failureType = 'network';
			const accounts = (await ok(client.GET('/accounts'))).map(offlineAccount);
			if (offlineRevision() !== revision || !isCurrentSession(epoch) || offlineState.userId !== userId || !offlineState.enabled) return false;
			await reconcileCachedAccounts(userId, accounts);
			const [rawCategories, rawTags] = await Promise.all([ok(client.GET('/categories')), ok(client.GET('/tags'))]);
			const categories = rawCategories.map(offlineCategory);
			const tags = rawTags.map(offlineTag);
			const staged = await Promise.all(
				labels.map(async (month) => {
					const { from, to } = periodBounds(month, profile.month_start_day);
					const query = { from, to };
					const summaryQuery = { ...query, exclude: profile.hidden_accounts.join(',') };
					const [entries, summary, summaryWithPlanned] = await Promise.all([
						ok(client.GET('/entries', { params: { query: { ...query, exclude: '', include_planned: true } } })),
						ok(client.GET('/summary', { params: { query: summaryQuery } })),
						ok(client.GET('/summary', { params: { query: { ...summaryQuery, include_planned: true } } }))
					]);
					return {
						key: snapshotKey(userId, from, to),
						userId,
						from,
						to,
						kind,
						summaryExclude: profile.hidden_accounts.join(','),
						entries: entries.map(offlineEntry),
						summary,
						summaryWithPlanned,
						accounts,
						categories,
						tags,
						capturedStartedAt: startedAt,
						capturedAt: stamp()
					} satisfies OfflineSnapshot;
				})
			);
			if (offlineRevision() !== revision || !isCurrentSession(epoch) || offlineState.userId !== userId || !offlineState.enabled) return false;
			const completedAt = stamp();
			failureType = 'storage';
			await publishSnapshots(userId, staged, completedAt, replaceRolling);
			const coverage: OfflineCoverage | null = await readCoverage(userId);
			offlineState.coverage = coverage;
			offlineState.error = '';
			return true;
		} catch (error) {
			if (offlineRevision() !== revision || !isCurrentSession(epoch) || offlineState.userId !== userId) return false;
			const type = error instanceof ApiError ? 'server' : failureType;
			offlineState.error = type;
			try {
				if (error instanceof ApiError && error.status === 403) await purgeOfflineSnapshots(userId);
				else await failRefresh(userId, type);
				offlineState.coverage = await readCoverage(userId);
			} catch (storageError) {
				offlineState.error = 'storage';
				throw storageError;
			}
			return false;
		} finally {
			offlineState.refreshing = false;
			activeRefresh = null;
		}
	})();
	return activeRefresh;
}

export async function cachedSnapshot(userId: string, query: RangeQuery): Promise<CachedOfflineSnapshot | null> {
	const profile = await offlineProfileFor(userId);
	if (!profile) return null;
	const bounds = query.month ? periodBounds(query.month, profile.month_start_day) : query.from && query.to ? { from: query.from, to: query.to } : null;
	if (!bounds) return null;
	const snapshot = await readSnapshot(userId, bounds.from, bounds.to);
	if (!snapshot) return null;
	const requestedExclude = query.exclude ?? profile.hidden_accounts.join(',');
	const exactCoverage = snapshot.from === bounds.from && snapshot.to === bounds.to;
	const summary = query.include_planned ? snapshot.summaryWithPlanned ?? null : snapshot.summary;
	const now = Date.now();
	return {
		...snapshot,
		// The cached totals below stay the download-time snapshot; only the rows follow the clock.
		entries: snapshot.entries
			.map((entry) => ({ ...entry, planned: isPlannedNow(entry, now) }))
			.filter((entry) => {
				const date = entry.occurred_local.slice(0, 10);
				const hidden = query.include_planned === false && entry.planned && (entry.kind === 'expense' || entry.kind === 'income');
				return !hidden && date >= bounds.from && date < bounds.to;
			}),
		summary: exactCoverage && snapshot.summaryExclude === requestedExclude ? summary : null
	};
}

export async function currentOfflineSnapshot(profile: OfflineProfile): Promise<OfflineSnapshot | null> {
	const label = labelOf(localInputNow(profile.timezone).slice(0, 10), profile.month_start_day);
	const bounds = periodBounds(label, profile.month_start_day);
	return readSnapshot(profile.userId, bounds.from, bounds.to);
}
