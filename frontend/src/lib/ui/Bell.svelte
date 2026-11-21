<script lang="ts">
	import { Bell, Settings, X } from '@lucide/svelte';
	import { onMount, tick } from 'svelte';
	import { t } from '#lib/i18n.svelte.ts';
	import { loadNotices, notices, panel } from '#lib/notifications.svelte.ts';
	import { loadSummary, summary } from '#lib/summary.svelte.ts';
	import NoticeList from './NoticeList.svelte';

	let btn = $state<HTMLButtonElement>(),
		dialog = $state<HTMLDivElement>();
	const n = $derived(summary.data?.unread ?? 0);
	const label = $derived(n ? t('bell.label_unread', { n: String(n) }) : t('bell.label'));

	// Focus enters the dialog when it opens (also from the Resumen link) and returns to the bell on close.
	// On the phone the list is a modal drawer: Tab wraps inside it.
	const phone = () => !matchMedia('(min-width: 1024px)').matches;
	function trap(e: KeyboardEvent) {
		if (e.key !== 'Tab' || !phone() || !dialog) return;
		const f = [...dialog.querySelectorAll<HTMLElement>('button, a[href]')];
		const [first, last] = [f[0], f[f.length - 1]];
		const at = document.activeElement;
		if (e.shiftKey && (at === first || at === dialog)) (e.preventDefault(), last.focus());
		else if (!e.shiftKey && at === last) (e.preventDefault(), first.focus());
	}
	// A window left open learns of new notices when it is shown again or the service worker gets a push.
	function refresh() {
		void loadSummary();
		if (panel.open) void loadNotices();
	}
	onMount(() => {
		const visible = () => document.visibilityState === 'visible' && panel.open && void loadNotices();
		const message = (e: MessageEvent) => e.data?.type === 'push' && refresh();
		document.addEventListener('visibilitychange', visible);
		navigator.serviceWorker?.addEventListener('message', message);
		return () => {
			document.removeEventListener('visibilitychange', visible);
			navigator.serviceWorker?.removeEventListener('message', message);
		};
	});

	let was = false;
	$effect(() => {
		const open = panel.open;
		if (open) {
			void loadNotices();
			void tick().then(() => dialog?.focus());
		} else if (was) void tick().then(() => btn?.focus());
		was = open;
	});
</script>

<svelte:window onkeydown={(e) => panel.open && e.key === 'Escape' && (panel.open = false)} />

<div class="relative">
	<button bind:this={btn} type="button" class="relative grid size-11 place-items-center rounded-lg {panel.open ? 'bg-surface2 text-ink' : 'text-muted'}" aria-haspopup="dialog" aria-expanded={panel.open} aria-label={label} onclick={() => (panel.open = !panel.open)}>
		<Bell class="size-5" aria-hidden="true" />
		{#if n}<span aria-hidden="true" class="num absolute right-0.5 top-1 grid h-5 min-w-5 place-items-center rounded-full bg-acc px-1 text-[11px] font-semibold text-white">{n}</span>{/if}
	</button>
	<span class="sr-only" aria-live="polite">{n ? label : ''}</span>
	{#if panel.open}
		<button type="button" tabindex="-1" aria-hidden="true" class="fixed inset-0 z-40 bg-scrim lg:bg-transparent" onclick={() => (panel.open = false)}></button>
		<div bind:this={dialog} tabindex="-1" role="dialog" aria-modal={phone()} onkeydown={trap} aria-label={t('bell.label')} class="fixed inset-y-0 right-0 z-50 flex w-[92%] max-w-[380px] flex-col overflow-hidden border-l border-line bg-surface outline-none lg:absolute lg:inset-y-auto lg:top-full lg:mt-2 lg:max-h-[calc(100dvh-6rem)] lg:w-[420px] lg:max-w-none lg:rounded-xl lg:border lg:shadow-2xl lg:shadow-black/40">
			<div class="flex min-h-14 shrink-0 items-center gap-2 border-b border-line pl-4 pr-1">
				<h2 class="flex-1 whitespace-nowrap font-semibold">{t('bell.label')}{#if n}<span class="num ml-1 text-sm font-normal text-muted">· {t('bell.unread_n', { n: String(n) })}</span>{/if}</h2>
				<button type="button" class="grid size-11 place-items-center text-muted lg:hidden" aria-label={t('bell.close')} onclick={() => (panel.open = false)}><X class="size-5" aria-hidden="true" /></button>
			</div>
			{#if notices.items.length}
				<div class="min-h-0 flex-1 overflow-y-auto"><NoticeList items={notices.items} /></div>
			{:else if notices.error}
				<p role="alert" class="flex-1 p-6 text-center text-exp">{t('bell.error')}</p>
			{:else if notices.loaded}
				<div class="grid flex-1 place-items-center px-8 py-12 text-center">
					<div>
						<span class="mx-auto grid size-12 place-items-center rounded-full bg-surface2 text-muted"><Bell class="size-6" aria-hidden="true" /></span>
						<p class="mt-4 font-semibold">{t('bell.empty')}</p>
						<p class="mt-1 text-sm text-muted">{t('bell.empty_hint')}</p>
					</div>
				</div>
			{:else}<div class="flex-1"></div>{/if}
			<a href="/settings?tab=notifications" class="flex min-h-12 shrink-0 items-center gap-2 border-t border-line px-4 text-sm text-muted" onclick={() => (panel.open = false)}><Settings class="size-4" aria-hidden="true" />{t('bell.channels')}<span class="ml-auto font-semibold text-acct">{t('bell.settings')}</span></a>
		</div>
	{/if}
</div>
