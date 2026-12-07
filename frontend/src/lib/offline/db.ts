import type { OfflineCoverage, OfflinePreference, OfflineProfile, OfflineSnapshot } from './types.ts';
import { snapshotKey } from './types.ts';

const DB_NAME = 'coincraft-offline';
const DB_VERSION = 1;
const ACTIVE_IDENTITY = 'active';
const CHANNEL_NAME = 'coincraft-offline-state';
type Invalidation = { type: 'identity' | 'cleared' | 'opted-out' | 'persistence'; userId: string };
const invalidationListeners = new Set<(message: Invalidation) => void>();
let invalidationChannel: BroadcastChannel | null = null;
let revision = 0;

if (typeof window !== 'undefined' && 'BroadcastChannel' in window) {
	invalidationChannel = new BroadcastChannel(CHANNEL_NAME);
	invalidationChannel.onmessage = ({ data }: MessageEvent<Invalidation>) => {
		if (data.type !== 'persistence') revision++;
		for (const listener of invalidationListeners) listener(data);
	};
}

export function onOfflineInvalidation(listener: (message: Invalidation) => void) {
	invalidationListeners.add(listener);
	return () => invalidationListeners.delete(listener);
}

export function offlineRevision() {
	return revision;
}

function broadcast(message: Invalidation) {
	if (message.type !== 'persistence') revision++;
	for (const listener of invalidationListeners) listener(message);
	invalidationChannel?.postMessage(message);
}

function openDatabase(): Promise<IDBDatabase> {
	if (typeof indexedDB === 'undefined') return Promise.reject(new Error('IndexedDB is unavailable'));
	return new Promise((resolve, reject) => {
		const request = indexedDB.open(DB_NAME, DB_VERSION);
		request.onupgradeneeded = () => {
			const db = request.result;
			if (!db.objectStoreNames.contains('profiles')) db.createObjectStore('profiles', { keyPath: 'userId' });
			if (!db.objectStoreNames.contains('preferences')) db.createObjectStore('preferences', { keyPath: 'userId' });
			if (!db.objectStoreNames.contains('snapshots')) {
				const snapshots = db.createObjectStore('snapshots', { keyPath: 'key' });
				snapshots.createIndex('userId', 'userId', { unique: false });
			}
			if (!db.objectStoreNames.contains('coverage')) db.createObjectStore('coverage', { keyPath: 'userId' });
			if (!db.objectStoreNames.contains('outbox')) {
				const outbox = db.createObjectStore('outbox', { keyPath: 'id' });
				outbox.createIndex('userId', 'userId', { unique: false });
			}
			if (!db.objectStoreNames.contains('identity')) db.createObjectStore('identity', { keyPath: 'slot' });
		};
		request.onsuccess = () => resolve(request.result);
		request.onerror = () => reject(request.error ?? new Error('Could not open offline storage'));
	});
}

function transaction<T>(stores: string[], mode: IDBTransactionMode, action: (tx: IDBTransaction, fail: (error: unknown) => void) => T): Promise<Awaited<T>> {
	return openDatabase().then(
		(db) =>
			new Promise<Awaited<T>>((resolve, reject) => {
				let tx: IDBTransaction;
				let result: T;
				let failure: unknown;
				try {
					tx = db.transaction(stores, mode);
					result = action(tx, (error) => {
						failure = error;
						tx.abort();
					});
				} catch (error) {
					db.close();
					reject(error);
					return;
				}
				tx.oncomplete = () => {
					db.close();
					void Promise.resolve(result).then(resolve, reject);
				};
				tx.onabort = () => {
					db.close();
					reject(failure ?? tx.error ?? new Error('Offline storage transaction aborted'));
				};
				tx.onerror = () => {
					failure ??= tx.error ?? new Error('Offline storage transaction failed');
				};
			})
	);
}

function requestResult<T>(request: IDBRequest<T>, tx: IDBTransaction, fail: (error: unknown) => void, done: (value: T) => void) {
	request.onsuccess = () => done(request.result);
	request.onerror = () => fail(request.error ?? tx.error ?? new Error('Offline storage request failed'));
}

async function updatePersistenceStatus(userId: string) {
	const persist = navigator.storage?.persist;
	if (!persist) return;
	let persistence: OfflinePreference['persistence'];
	try {
		persistence = (await persist.call(navigator.storage)) ? 'granted' : 'denied';
	} catch {
		persistence = 'denied';
	}
	let updated = false;
	await transaction(['preferences'], 'readwrite', (tx, fail) => {
		const request = tx.objectStore('preferences').get(userId) as IDBRequest<OfflinePreference | undefined>;
		requestResult(request, tx, fail, (preference) => {
			if (!preference?.enabled) return;
			tx.objectStore('preferences').put({ ...preference, persistence });
			updated = true;
		});
	});
	if (updated) broadcast({ type: 'persistence', userId });
}

/** Stops serving the cached profile on a signed-out screen: its data stays, and that user's next online `/me` restores access. */
export async function retireOfflineIdentity(): Promise<void> {
	let userId = '';
	await transaction(['identity'], 'readwrite', (tx, fail) => {
		const identities = tx.objectStore('identity');
		requestResult(identities.get(ACTIVE_IDENTITY) as IDBRequest<{ userId: string } | undefined>, tx, fail, (identity) => {
			if (!identity) return;
			userId = identity.userId;
			identities.delete(ACTIVE_IDENTITY);
		});
	});
	if (userId) broadcast({ type: 'cleared', userId });
}

export async function enableOffline(profile: OfflineProfile): Promise<OfflinePreference['persistence']> {
	const persistence = typeof navigator.storage?.persist === 'function' ? 'unknown' : 'unsupported';
	await transaction(['profiles', 'preferences', 'identity'], 'readwrite', (tx) => {
		const preference: OfflinePreference = { userId: profile.userId, enabled: true, persistence };
		tx.objectStore('profiles').put(profile);
		tx.objectStore('preferences').put(preference);
		tx.objectStore('identity').put({ slot: ACTIVE_IDENTITY, userId: profile.userId });
	});
	broadcast({ type: 'identity', userId: profile.userId });
	if (persistence === 'unknown') {
		void updatePersistenceStatus(profile.userId).catch((error) => console.error('Offline persistence status could not be saved', error));
	}
	return persistence;
}

export async function activateOnlineProfile(profile: OfflineProfile, isCurrent: () => boolean = () => true): Promise<boolean> {
	let activated = false;
	const enabled = await transaction(['profiles', 'preferences', 'identity'], 'readwrite', (tx, fail) => {
		const preferences = tx.objectStore('preferences');
		const request = preferences.get(profile.userId) as IDBRequest<OfflinePreference | undefined>;
		return new Promise<boolean>((resolve) => {
			requestResult(request, tx, fail, (preference) => {
				if (!isCurrent()) return resolve(false);
				const enabled = preference?.enabled === true;
				if (enabled) {
					tx.objectStore('profiles').put(profile);
					tx.objectStore('identity').put({ slot: ACTIVE_IDENTITY, userId: profile.userId });
				} else {
					tx.objectStore('profiles').delete(profile.userId);
					tx.objectStore('identity').delete(ACTIVE_IDENTITY);
				}
				activated = true;
				resolve(enabled);
			});
		});
	});
	if (activated) broadcast({ type: 'identity', userId: profile.userId });
	return enabled;
}

export function offlinePreference(userId: string): Promise<OfflinePreference | undefined> {
	return transaction(['preferences'], 'readonly', (tx, fail) => {
		let result: OfflinePreference | undefined;
		requestResult(tx.objectStore('preferences').get(userId) as IDBRequest<OfflinePreference | undefined>, tx, fail, (value) => (result = value));
		return new Promise<OfflinePreference | undefined>((resolve, reject) => {
			tx.addEventListener('complete', () => resolve(result), { once: true });
			tx.addEventListener('abort', () => reject(tx.error ?? new Error('Offline preference read aborted')), { once: true });
		});
	});
}

export function offlineProfileFor(userId: string): Promise<OfflineProfile | undefined> {
	return transaction(['profiles'], 'readonly', (tx, fail) => {
		let result: OfflineProfile | undefined;
		requestResult(tx.objectStore('profiles').get(userId) as IDBRequest<OfflineProfile | undefined>, tx, fail, (value) => (result = value));
		return new Promise<OfflineProfile | undefined>((resolve, reject) => {
			tx.addEventListener('complete', () => resolve(result), { once: true });
			tx.addEventListener('abort', () => reject(tx.error ?? new Error('Offline profile read aborted')), { once: true });
		});
	});
}

export function activeOfflineProfile(): Promise<OfflineProfile | null> {
	return transaction(['identity', 'preferences', 'profiles'], 'readonly', (tx, fail) => {
		const identity = tx.objectStore('identity').get(ACTIVE_IDENTITY) as IDBRequest<{ slot: string; userId: string } | undefined>;
		const preferences = tx.objectStore('preferences');
		const profiles = tx.objectStore('profiles');
		let result: OfflineProfile | null = null;
		requestResult(identity, tx, fail, (active) => {
			if (!active?.userId) return;
			const preferenceRequest = preferences.get(active.userId) as IDBRequest<OfflinePreference | undefined>;
			requestResult(preferenceRequest, tx, fail, (preference) => {
				if (!preference?.enabled) return;
				const profileRequest = profiles.get(active.userId) as IDBRequest<OfflineProfile | undefined>;
				requestResult(profileRequest, tx, fail, (profile) => {
					if (profile?.userId === active.userId) result = profile;
				});
			});
		});
		return new Promise<OfflineProfile | null>((resolve, reject) => {
			tx.addEventListener('complete', () => resolve(result), { once: true });
			tx.addEventListener('abort', () => reject(tx.error ?? new Error('Offline identity read aborted')), { once: true });
		});
	});
}

export async function disableOffline(userId: string): Promise<void> {
	await transaction(['preferences', 'profiles', 'snapshots', 'coverage', 'identity'], 'readwrite', (tx, fail) => {
		tx.objectStore('preferences').put({ userId, enabled: false, persistence: 'unknown' } satisfies OfflinePreference);
		tx.objectStore('profiles').delete(userId);
		tx.objectStore('coverage').delete(userId);
		const range = IDBKeyRange.only(userId);
		const request = tx.objectStore('snapshots').index('userId').openKeyCursor(range);
		request.onsuccess = () => {
			const cursor = request.result;
			if (cursor) {
				tx.objectStore('snapshots').delete(cursor.primaryKey);
				cursor.continue();
			}
		};
		request.onerror = () => fail(request.error ?? new Error('Could not clear offline snapshots'));
		const active = tx.objectStore('identity').get(ACTIVE_IDENTITY) as IDBRequest<{ slot: string; userId: string } | undefined>;
		requestResult(active, tx, fail, (identity) => {
			if (identity?.userId === userId) tx.objectStore('identity').delete(ACTIVE_IDENTITY);
		});
	});
	broadcast({ type: 'opted-out', userId });
}

export async function clearOfflineUser(userId: string): Promise<void> {
	await transaction(['preferences', 'profiles', 'snapshots', 'coverage', 'identity'], 'readwrite', (tx, fail) => {
		tx.objectStore('preferences').delete(userId);
		tx.objectStore('profiles').delete(userId);
		tx.objectStore('coverage').delete(userId);
		const request = tx.objectStore('snapshots').index('userId').openKeyCursor(IDBKeyRange.only(userId));
		request.onsuccess = () => {
			const cursor = request.result;
			if (cursor) {
				tx.objectStore('snapshots').delete(cursor.primaryKey);
				cursor.continue();
			}
		};
		request.onerror = () => fail(request.error ?? new Error('Could not clear offline snapshots'));
		const active = tx.objectStore('identity').get(ACTIVE_IDENTITY) as IDBRequest<{ slot: string; userId: string } | undefined>;
		requestResult(active, tx, fail, (identity) => {
			if (identity?.userId === userId) tx.objectStore('identity').delete(ACTIVE_IDENTITY);
		});
	});
	broadcast({ type: 'cleared', userId });
}

export async function clearActiveOfflineUser(): Promise<void> {
	let userId = '';
	await transaction(['preferences', 'profiles', 'snapshots', 'coverage', 'identity'], 'readwrite', (tx, fail) => {
		const active = tx.objectStore('identity').get(ACTIVE_IDENTITY) as IDBRequest<{ slot: string; userId: string } | undefined>;
		requestResult(active, tx, fail, (identity) => {
			if (!identity?.userId) return;
			userId = identity.userId;
			tx.objectStore('identity').delete(ACTIVE_IDENTITY);
			tx.objectStore('preferences').delete(userId);
			tx.objectStore('profiles').delete(userId);
			tx.objectStore('coverage').delete(userId);
			const snapshots = tx.objectStore('snapshots').index('userId').openKeyCursor(IDBKeyRange.only(userId));
			snapshots.onsuccess = () => {
				const cursor = snapshots.result;
				if (cursor) {
					tx.objectStore('snapshots').delete(cursor.primaryKey);
					cursor.continue();
				}
			};
			snapshots.onerror = () => fail(snapshots.error ?? new Error('Could not clear offline snapshots'));
		});
		return new Promise<void>((resolve, reject) => {
			tx.addEventListener('complete', () => resolve(), { once: true });
			tx.addEventListener('abort', () => reject(tx.error ?? new Error('Offline sign-out clear aborted')), { once: true });
		});
	});
	if (userId) broadcast({ type: 'cleared', userId });
}

export function reconcileCachedAccounts(userId: string, accounts: OfflineSnapshot['accounts']): Promise<void> {
	const allowed = new Set(accounts.map((account) => account.id));
	return transaction(['preferences', 'identity', 'snapshots'], 'readwrite', (tx, fail) => {
		let remaining = 3;
		let preference: OfflinePreference | undefined;
		let identity: { slot: string; userId: string } | undefined;
		let snapshots: OfflineSnapshot[] = [];
		const reconcile = () => {
			if (--remaining !== 0) return;
			if (!preference?.enabled || identity?.userId !== userId) return fail(new Error('Offline identity changed during access reconciliation'));
			for (const snapshot of snapshots) {
				const entries = snapshot.entries.filter((entry) => allowed.has(entry.account_id));
				const accessChanged = snapshot.accounts.some((account) => !allowed.has(account.id)) || entries.length !== snapshot.entries.length;
				tx.objectStore('snapshots').put({
					...snapshot,
					accounts,
					entries,
					summary: accessChanged ? null : snapshot.summary,
					summaryWithPlanned: accessChanged ? null : snapshot.summaryWithPlanned,
					summaryExclude: accessChanged ? '__access_changed__' : snapshot.summaryExclude
				});
			}
		};
		requestResult(tx.objectStore('preferences').get(userId) as IDBRequest<OfflinePreference | undefined>, tx, fail, (value) => {
			preference = value;
			reconcile();
		});
		requestResult(tx.objectStore('identity').get(ACTIVE_IDENTITY) as IDBRequest<{ slot: string; userId: string } | undefined>, tx, fail, (value) => {
			identity = value;
			reconcile();
		});
		requestResult(tx.objectStore('snapshots').index('userId').getAll(IDBKeyRange.only(userId)) as IDBRequest<OfflineSnapshot[]>, tx, fail, (value) => {
			snapshots = value;
			reconcile();
		});
	});
}

export async function purgeOfflineSnapshots(userId: string): Promise<void> {
	await transaction(['snapshots', 'coverage'], 'readwrite', (tx, fail) => {
		const request = tx.objectStore('snapshots').index('userId').openKeyCursor(IDBKeyRange.only(userId));
		request.onsuccess = () => {
			const cursor = request.result;
			if (cursor) {
				tx.objectStore('snapshots').delete(cursor.primaryKey);
				cursor.continue();
			}
		};
		request.onerror = () => fail(request.error ?? new Error('Could not purge offline snapshots'));
		tx.objectStore('coverage').put({ userId, ranges: [], lastAttemptAt: null, lastSuccessfulAt: null, lastError: 'server' } satisfies OfflineCoverage);
	});
}

export function beginRefresh(userId: string, at: string): Promise<void> {
	return transaction(['coverage'], 'readwrite', (tx) => {
		const request = tx.objectStore('coverage').get(userId) as IDBRequest<OfflineCoverage | undefined>;
		request.onsuccess = () => {
			const previous = request.result ?? { userId, ranges: [], lastAttemptAt: null, lastSuccessfulAt: null, lastError: null };
			tx.objectStore('coverage').put({ ...previous, lastAttemptAt: at, lastError: null });
		};
	});
}

export function failRefresh(userId: string, error: OfflineCoverage['lastError']): Promise<void> {
	return transaction(['coverage'], 'readwrite', (tx) => {
		const request = tx.objectStore('coverage').get(userId) as IDBRequest<OfflineCoverage | undefined>;
		request.onsuccess = () => {
			const previous = request.result ?? { userId, ranges: [], lastAttemptAt: null, lastSuccessfulAt: null, lastError: null };
			tx.objectStore('coverage').put({ ...previous, lastError: error });
		};
	});
}

export function publishSnapshots(userId: string, staged: OfflineSnapshot[], lastSuccessfulAt: string, replaceRolling: boolean): Promise<void> {
	return transaction(['preferences', 'identity', 'snapshots', 'coverage'], 'readwrite', (tx, fail) => {
		let remaining = 3;
		let pref: OfflinePreference | undefined;
		let identity: { slot: string; userId: string } | undefined;
		let previous: OfflineCoverage | undefined;
		const publish = () => {
			if (--remaining !== 0) return;
			if (!pref?.enabled || identity?.userId !== userId) return fail(new Error('Offline identity changed during download'));
			const nextRanges = new Map((previous?.ranges ?? []).map((range) => [range.key, range]));
			const stagedKeys = new Set(staged.map((snapshot) => snapshot.key));
			if (replaceRolling) {
				for (const range of nextRanges.values()) {
					if (range.kind === 'rolling' && !stagedKeys.has(range.key)) {
						tx.objectStore('snapshots').delete(range.key);
						nextRanges.delete(range.key);
					}
				}
			}
			for (const snapshot of staged) {
				const prior = nextRanges.get(snapshot.key);
				const kind = prior?.kind === 'extra' ? 'extra' : snapshot.kind;
				tx.objectStore('snapshots').put({ ...snapshot, kind });
				nextRanges.set(snapshot.key, { key: snapshot.key, from: snapshot.from, to: snapshot.to, kind, capturedAt: lastSuccessfulAt });
			}
			tx.objectStore('coverage').put({
				userId,
				ranges: [...nextRanges.values()],
				lastAttemptAt: previous?.lastAttemptAt ?? lastSuccessfulAt,
				lastSuccessfulAt,
				lastError: null
			} satisfies OfflineCoverage);
		};
		requestResult(tx.objectStore('preferences').get(userId) as IDBRequest<OfflinePreference | undefined>, tx, fail, (value) => {
			pref = value;
			publish();
		});
		requestResult(tx.objectStore('identity').get(ACTIVE_IDENTITY) as IDBRequest<{ slot: string; userId: string } | undefined>, tx, fail, (value) => {
			identity = value;
			publish();
		});
		requestResult(tx.objectStore('coverage').get(userId) as IDBRequest<OfflineCoverage | undefined>, tx, fail, (value) => {
			previous = value;
			publish();
		});
	});
}

export function readSnapshot(userId: string, from: string, to: string): Promise<OfflineSnapshot | null> {
	return transaction(['preferences', 'identity', 'snapshots'], 'readonly', (tx, fail) => {
		let result: OfflineSnapshot | null = null;
		let enabled = false;
		let active = '';
		requestResult(tx.objectStore('preferences').get(userId) as IDBRequest<OfflinePreference | undefined>, tx, fail, (value) => {
			enabled = value?.enabled === true;
		});
		requestResult(tx.objectStore('identity').get(ACTIVE_IDENTITY) as IDBRequest<{ slot: string; userId: string } | undefined>, tx, fail, (value) => {
			active = value?.userId ?? '';
		});
		requestResult(tx.objectStore('snapshots').index('userId').getAll(IDBKeyRange.only(userId)) as IDBRequest<OfflineSnapshot[]>, tx, fail, (snapshots) => {
			result = snapshots
				.filter((snapshot) => snapshot.from <= from && snapshot.to >= to)
				.toSorted((a, b) => Date.parse(a.to) - Date.parse(a.from) - (Date.parse(b.to) - Date.parse(b.from)))[0] ?? null;
		});
		return new Promise<OfflineSnapshot | null>((resolve, reject) => {
			tx.addEventListener('complete', () => resolve(enabled && active === userId ? result : null), { once: true });
			tx.addEventListener('abort', () => reject(tx.error ?? new Error('Offline snapshot read aborted')), { once: true });
		});
	});
}

export function readCoverage(userId: string): Promise<OfflineCoverage | null> {
	return transaction(['preferences', 'identity', 'coverage'], 'readonly', (tx, fail) => {
		let enabled = false;
		let active = '';
		let coverage: OfflineCoverage | null = null;
		let remaining = 3;
		const done = () => {
			if (--remaining === 0 && (!enabled || active !== userId)) coverage = null;
		};
		requestResult(tx.objectStore('preferences').get(userId) as IDBRequest<OfflinePreference | undefined>, tx, fail, (value) => {
			enabled = value?.enabled === true;
			done();
		});
		requestResult(tx.objectStore('identity').get(ACTIVE_IDENTITY) as IDBRequest<{ slot: string; userId: string } | undefined>, tx, fail, (value) => {
			active = value?.userId ?? '';
			done();
		});
		requestResult(tx.objectStore('coverage').get(userId) as IDBRequest<OfflineCoverage | null>, tx, fail, (value) => {
			coverage = value ?? null;
			done();
		});
		return new Promise<OfflineCoverage | null>((resolve, reject) => {
			tx.addEventListener('complete', () => resolve(coverage), { once: true });
			tx.addEventListener('abort', () => reject(tx.error ?? new Error('Offline coverage read aborted')), { once: true });
		});
	});
}
