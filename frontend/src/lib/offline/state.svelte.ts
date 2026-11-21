import type { OfflineCoverage, OfflinePreference, OfflineProfile } from './types.ts';
import { offlinePreference, onOfflineInvalidation } from './db.ts';

export const offlineState = $state({
	userId: '',
	enabled: false,
	persistence: 'unknown' as OfflinePreference['persistence'],
	coverage: null as OfflineCoverage | null,
	refreshing: false,
	error: '' as '' | 'network' | 'server' | 'storage',
	cachedProfile: null as OfflineProfile | null
});

export function setOfflineState(userId: string, preference: OfflinePreference | undefined, coverage: OfflineCoverage | null, profile: OfflineProfile | null) {
	offlineState.userId = userId;
	offlineState.enabled = preference?.enabled === true && profile?.userId === userId;
	offlineState.persistence = preference?.persistence ?? 'unknown';
	offlineState.coverage = offlineState.enabled ? coverage : null;
	offlineState.cachedProfile = offlineState.enabled ? profile : null;
	offlineState.error = offlineState.coverage?.lastError ?? '';
}

export function clearOfflineState() {
	Object.assign(offlineState, {
		userId: '',
		enabled: false,
		persistence: 'unknown',
		coverage: null,
		refreshing: false,
		error: '',
		cachedProfile: null
	});
}

onOfflineInvalidation((message) => {
	if (message.type === 'identity' && offlineState.userId !== message.userId) clearOfflineState();
	if ((message.type === 'cleared' || message.type === 'opted-out') && offlineState.userId === message.userId) clearOfflineState();
	if (message.type === 'persistence' && offlineState.userId === message.userId) {
		void offlinePreference(message.userId)
			.then((preference) => {
				if (offlineState.userId === message.userId && offlineState.enabled) offlineState.persistence = preference?.persistence ?? 'unknown';
			})
			.catch((error) => {
				offlineState.error = 'storage';
				console.error('Offline persistence status could not be read', error);
			});
	}
});
