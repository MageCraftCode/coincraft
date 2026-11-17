<script lang="ts">
	import { onMount, tick } from 'svelte';
	import { LoaderCircle, Server, ShieldAlert, Wifi, WifiOff, X } from '@lucide/svelte';
	import { connectivity, closeConnectionDialog, openConnectionDialog, resetConnectionDialog, restoreConnectionFocus, retryConnectivity, startConnectivity, type AuthCheck, type ConnectionState } from '#lib/connectivity.svelte.ts';
	import { t, type Key } from '#lib/i18n.svelte.ts';

	let { placement, authCheck }: { placement: 'header' | 'strip'; authCheck: AuthCheck } = $props();
	let dialog = $state<HTMLDialogElement>();
	let wasOpen = false;
	const owner = $derived(placement === 'header');
	const stateKeys: Record<ConnectionState, Key> = {
		checking: 'connectivity.checking',
		online: 'connectivity.online',
		offline: 'connectivity.offline',
		serverUnavailable: 'connectivity.server_unavailable',
		signInRequired: 'connectivity.sign_in_required',
		unconfirmed: 'connectivity.unconfirmed'
	};
	const descriptionKeys: Record<ConnectionState, Key> = {
		checking: 'connectivity.checking_detail',
		online: 'connectivity.online_detail',
		offline: 'connectivity.offline_detail',
		serverUnavailable: 'connectivity.server_unavailable_detail',
		signInRequired: 'connectivity.sign_in_required_detail',
		unconfirmed: 'connectivity.unconfirmed_detail'
	};
	const stateLabel = $derived(t(stateKeys[connectivity.status]));

	onMount(() => {
		if (!owner) return;
		const stopConnectivity = startConnectivity(authCheck);
		return () => {
			stopConnectivity();
			resetConnectionDialog();
		};
	});

	$effect(() => {
		const open = owner && connectivity.dialogOpen;
		if (open && dialog && !dialog.open) {
			void tick().then(() => {
				if (owner && connectivity.dialogOpen && dialog && !dialog.open) {
					dialog.showModal();
					dialog.focus();
				}
			});
		} else if (!open && wasOpen) {
			if (dialog?.open) dialog.close();
			void tick().then(restoreConnectionFocus);
		}
		wasOpen = open;
	});

	function open(event: MouseEvent) {
		openConnectionDialog(event.currentTarget as HTMLButtonElement);
	}

	function close() {
		closeConnectionDialog();
	}

	function cancel(event: Event) {
		event.preventDefault();
		close();
	}

	function backdropClick(event: MouseEvent) {
		if (event.target === dialog) close();
	}

	function containFocus(event: KeyboardEvent) {
		if (event.key !== 'Tab' || !dialog) return;
		const focusable = dialog.querySelectorAll<HTMLElement>('button:not([disabled]), [href], input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])');
		if (!focusable.length) {
			event.preventDefault();
			dialog.focus();
			return;
		}
		const first = focusable[0];
		const last = focusable[focusable.length - 1];
		if (event.shiftKey && (document.activeElement === first || document.activeElement === dialog)) {
			event.preventDefault();
			last.focus();
		} else if (!event.shiftKey && document.activeElement === last) {
			event.preventDefault();
			first.focus();
		}
	}
</script>

{#if placement === 'header'}
	<button type="button" class="hidden h-10 items-center gap-2 rounded-lg border border-line px-3 text-sm text-muted hover:bg-surface2 lg:flex" aria-label="{t('connectivity.title')}: {stateLabel}" aria-haspopup="dialog" aria-expanded={connectivity.dialogOpen} onclick={open}>
		{#if connectivity.status === 'checking'}<LoaderCircle class="size-4 motion-safe:animate-spin" aria-hidden="true" />
		{:else if connectivity.status === 'online'}<Wifi class="size-4 text-ok" aria-hidden="true" />
		{:else if connectivity.status === 'offline'}<WifiOff class="size-4 text-exp" aria-hidden="true" />
		{:else if connectivity.status === 'serverUnavailable'}<Server class="size-4 text-exp" aria-hidden="true" />
		{:else}<ShieldAlert class="size-4 text-exp" aria-hidden="true" />{/if}
		<span>{stateLabel}</span>
	</button>
{:else}
	<div class="border-b border-line bg-surface2 lg:hidden">
		<button type="button" class="flex min-h-10 w-full items-center gap-2 px-4 py-2 text-left text-sm text-muted" aria-label="{t('connectivity.title')}: {stateLabel}" aria-haspopup="dialog" aria-expanded={connectivity.dialogOpen} onclick={open}>
			{#if connectivity.status === 'checking'}<LoaderCircle class="size-4 motion-safe:animate-spin" aria-hidden="true" />
			{:else if connectivity.status === 'online'}<Wifi class="size-4 text-ok" aria-hidden="true" />
			{:else if connectivity.status === 'offline'}<WifiOff class="size-4 text-exp" aria-hidden="true" />
			{:else if connectivity.status === 'serverUnavailable'}<Server class="size-4 text-exp" aria-hidden="true" />
			{:else}<ShieldAlert class="size-4 text-exp" aria-hidden="true" />{/if}
			<span class="font-medium">{stateLabel}</span>
		</button>
	</div>
{/if}

{#if owner}
	<span class="sr-only" aria-live="polite" aria-atomic="true">{stateLabel}</span>
	{#if connectivity.dialogOpen}
		<dialog bind:this={dialog} aria-label={t('connectivity.title')} tabindex="-1" class="fixed inset-x-0 bottom-0 m-0 w-full max-w-none rounded-t-2xl border border-line bg-surface p-5 text-ink shadow-2xl outline-none backdrop:bg-scrim sm:inset-x-auto sm:bottom-auto sm:left-1/2 sm:top-1/2 sm:w-[min(100%-2rem,28rem)] sm:-translate-x-1/2 sm:-translate-y-1/2 sm:rounded-2xl" oncancel={cancel} onclick={backdropClick} onkeydown={containFocus}>
			<div class="flex items-center gap-3">
				<h2 class="flex-1 text-lg font-semibold">{t('connectivity.title')}</h2>
				<button type="button" class="grid size-10 place-items-center rounded-lg text-muted hover:bg-surface2" aria-label={t('connectivity.close')} onclick={close}><X class="size-5" aria-hidden="true" /></button>
			</div>
			<p class="mt-4 font-medium">{stateLabel}</p>
			<p class="mt-1 text-sm text-muted">{t(descriptionKeys[connectivity.status])}</p>
			<p class="mt-4 rounded-lg bg-surface2 p-3 text-sm text-muted">{t('connectivity.no_offline_data')}</p>
			<div class="mt-5 flex justify-end gap-2">
				<button type="button" class="min-h-11 rounded-lg border border-line px-4 text-sm font-medium hover:bg-surface2" onclick={() => void retryConnectivity(authCheck)}>{t('connectivity.retry')}</button>
				<button type="button" class="min-h-11 rounded-lg bg-acc px-4 text-sm font-semibold text-white" onclick={close}>{t('connectivity.close')}</button>
			</div>
		</dialog>
	{/if}
{/if}
