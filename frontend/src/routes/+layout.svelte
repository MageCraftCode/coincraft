<script lang="ts">
	import './layout.css';
	import favicon from '#lib/assets/favicon.svg';
	import { i18n } from '#lib/i18n.svelte.ts';
	import { announce } from '#lib/announce.svelte.ts';
	import { toast } from '#lib/toast.svelte.ts';
	import { me } from '#lib/me.svelte.ts';
	import { resetNotices } from '#lib/notifications.svelte.ts';
	import { resetSummary } from '#lib/summary.svelte.ts';
	import { invalidateConnectionSession } from '#lib/connectivity.svelte.ts';
	import { retireOfflineIdentity } from '#lib/offline/db.ts';
	import { page } from '$app/state';
	import type { LayoutProps } from './$types';

	let { children }: LayoutProps = $props();
	// Screen readers pick the voice from <html lang>.
	$effect(() => {
		document.documentElement.lang = i18n.lang;
	});
	let bare = $derived(['/login', '/invite', '/reset'].includes(page.url.pathname));
	// Signed-out pages are always dark (Shell applies the saved theme once /me answers).
	$effect(() => {
		if (bare) {
			invalidateConnectionSession();
			me.loaded = false;
			me.id = '';
			me.email = '';
			me.display_name = '';
			resetSummary();
			resetNotices();
			// Every sign-out, dead session or account switch lands here: nobody may bootstrap the previous user's cache.
			void retireOfflineIdentity().catch((error) => console.error('Offline identity could not be retired', error));
			// Class only: persisting it would overwrite a light user's saved choice (pw.theme).
			document.documentElement.classList.add('dark');
		}
	});
</script>

<svelte:head>
	<link rel="icon" href={favicon} />
</svelte:head>

{@render children()}
<!-- aria-live without role=status: an always-present status node would clash with every page that has its own -->
<div aria-live="polite" class="sr-only">{announce.text}</div>
{#if toast.text}<p role="status" data-testid="toast" class="num fixed inset-x-4 bottom-4 z-[60] rounded-xl border border-inc/50 bg-surface p-3 text-sm font-medium shadow-2xl sm:inset-x-auto sm:right-6 sm:bottom-6 sm:max-w-md">{toast.text}</p>{/if}
