import { goto } from '$app/navigation';
import { client, codeOf, ok, type Schemas } from './api';
import { loadSummary } from './summary.svelte';

export const notices = $state<{ items: Schemas['NotificationOut'][]; loaded: boolean; error: string | null }>({ items: [], loaded: false, error: null });
/** Whether the list is open; the Resumen link opens it too. */
export const panel = $state({ open: false });

let latest = 0;

/** Drops the previous user's notices and ignores their in-flight answer; the signed-out pages call it. */
export function resetNotices() {
	latest++;
	panel.open = false;
	Object.assign(notices, { items: [], loaded: false, error: null });
}

export async function loadNotices(): Promise<void> {
	const mine = ++latest;
	try {
		const items = await ok(client.GET('/notifications'));
		if (mine === latest) Object.assign(notices, { items, loaded: true, error: null });
	} catch (err) {
		if (mine === latest) notices.error = codeOf(err);
	}
}

export async function openNotice(n: Schemas['NotificationOut']): Promise<void> {
	panel.open = false;
	try {
		await ok(client.POST('/notifications/{id}/read', { params: { path: { id: n.id } } }));
		n.read = true;
		void loadSummary();
	} catch {
		// the link still works if marking it read failed
	}
	await goto(n.path ?? '/');
}

export async function dismissNotice(id: string): Promise<void> {
	await ok(client.POST('/notifications/{id}/dismiss', { params: { path: { id } } }));
	notices.items = notices.items.filter((n) => n.id !== id);
	void loadSummary();
}
