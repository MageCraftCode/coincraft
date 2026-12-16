<script lang="ts">
	import { Check, ChevronDown, Info, Search, X } from '@lucide/svelte';
	import { CATEGORY_ICONS, ICON_GROUPS, iconFor } from '#lib/categoryIcons.ts';
	import { t, type Key } from '#lib/i18n.svelte.ts';

	// Closed field + dialog (bottom sheet on a phone). The tap only marks an icon: `onchange` fires on "Use this icon".
	let { value, color, onchange }: { value: string | null | undefined; color?: string | null; onchange: (name: string) => void } = $props();
	const known = (v: string | null | undefined): v is string => !!v && Object.hasOwn(CATEGORY_ICONS, v);
	// An imported icon outside the allowlist: generic icon, labelled as imported, nothing marked until the user picks.
	const imported = $derived(value && !known(value) ? value : null);
	const Current = $derived(iconFor(value));

	let dialog: HTMLDialogElement,
		q = $state(''),
		picked = $state<string | null>(null),
		cur = $state<string | null>(null);
	const label = (k: string) => t(`icon.l.${k}` as Key);
	const fold = (s: string) => s.normalize('NFD').replace(/\p{M}/gu, '').toLowerCase();
	const words = $derived(fold(q).split(/\s+/).filter(Boolean));
	const sections = $derived(
		ICON_GROUPS.map((g) => ({
			id: g.id,
			icons: g.icons.filter((k) => {
				const hay = fold(`${label(k)} ${t(`icon.k.${k}` as Key)} ${k}`);
				return words.every((w) => hay.includes(w));
			})
		})).filter((s) => s.icons.length)
	);
	const flat = $derived(sections.flatMap((s) => s.icons as readonly string[]));
	const stop = $derived(flat.includes(cur ?? '') ? cur : (flat[0] ?? null));

	function open() {
		q = '';
		picked = known(value) ? value : null;
		cur = picked;
		dialog.showModal();
	}
	function use() {
		if (picked) onchange(picked);
		dialog.close();
	}
	// shortcut: arrows move one icon at a time (also up/down), not by grid row; upgrade if users ask for row moves.
	function onkey(e: KeyboardEvent, k: string) {
		const step = { ArrowRight: 1, ArrowDown: 1, ArrowLeft: -1, ArrowUp: -1 }[e.key];
		if (!step) return;
		e.preventDefault();
		const next = flat[flat.indexOf(k) + step];
		if (!next) return;
		cur = next;
		(dialog.querySelector(`[data-icon="${next}"]`) as HTMLElement | null)?.focus();
	}
	const status = $derived(!words.length ? t('icon.count', { n: String(ICON_GROUPS.reduce((n, g) => n + g.icons.length, 0)), g: String(ICON_GROUPS.length) }) : t(flat.length === 1 ? 'icon.results_one' : 'icon.results', { n: String(flat.length), q: q.trim() }));
</script>

<button type="button" aria-haspopup="dialog" class="flex min-h-11 w-full items-center gap-3 rounded-lg border border-line bg-surface2 px-3 py-2 text-left" onclick={open}>
	<span class="grid size-8 shrink-0 place-items-center rounded-full text-white" style="background:{color ?? '#64748b'}"><Current class="size-4" aria-hidden="true" /></span>
	<span class="min-w-0 flex-1">
		{#if imported}<span class="block truncate">{t('icon.imported', { name: imported })}</span>
		{:else}<span class="block truncate">{label(known(value) ? value : 'tag')}</span><span class="block truncate text-xs text-muted">{known(value) ? value : 'tag'}</span>{/if}
	</span>
	<ChevronDown class="size-5 shrink-0 text-muted" aria-hidden="true" />
</button>

<dialog bind:this={dialog} aria-labelledby="icon-picker-title" onclick={(e) => e.target === dialog && dialog.close()} class="fixed inset-x-0 bottom-0 m-0 mt-auto h-[85dvh] max-h-none w-full max-w-none flex-col rounded-t-2xl border border-line bg-surface p-0 text-ink shadow-2xl backdrop:bg-scrim open:flex sm:m-auto sm:h-[80dvh] sm:max-w-2xl sm:rounded-2xl">
	<span class="mx-auto mt-2 h-1 w-10 rounded-full bg-line sm:hidden" aria-hidden="true"></span>
	<div class="flex flex-col gap-3 px-4 pb-2 pt-2 sm:px-5 sm:pt-4">
		<div class="flex items-center justify-between gap-3">
			<h3 id="icon-picker-title" class="text-lg font-semibold">{t('icon.choose')}</h3>
			<button type="button" class="-mr-2 grid size-11 place-items-center text-muted" aria-label={t('entry.close')} onclick={() => dialog.close()}><X class="size-5" aria-hidden="true" /></button>
		</div>
		{#if imported}
			<p class="flex items-start gap-2 rounded-lg bg-surface2 p-3 text-sm"><Info class="mt-0.5 size-4 shrink-0" aria-hidden="true" />{t('icon.imported_note', { name: imported })}</p>
		{/if}
		<label class="relative block">
			<Search class="pointer-events-none absolute left-3 top-1/2 size-5 -translate-y-1/2 text-muted" aria-hidden="true" />
			<input type="search" bind:value={q} onkeydown={(e) => e.key === "Enter" && e.preventDefault()} aria-label={t('icon.search')} placeholder={t('icon.search')} class="min-h-11 w-full rounded-lg border border-line bg-surface2 pl-10 pr-3" />
		</label>
		<p role="status" aria-live="polite" class="text-sm text-muted">{status}</p>
	</div>
	<div class="min-h-0 flex-1 scroll-pt-10 overflow-y-auto border-t border-line/60 px-4 sm:px-5">
		{#if !sections.length}
			<div class="flex flex-col items-center gap-2 py-10 text-center">
				<Search class="size-8 text-muted" aria-hidden="true" />
				<p class="font-semibold">{t('icon.empty_title', { q: q.trim() })}</p>
				<p class="max-w-xs text-sm text-muted">{t('icon.empty_hint')}</p>
				<button type="button" class="inline-flex min-h-11 items-center rounded-lg bg-acc px-4 text-sm font-semibold text-white" onclick={() => (q = '')}>{t('icon.clear')}</button>
			</div>
		{:else}
			<div role="radiogroup" aria-label={t('cat.icon')}>
				{#each sections as s (s.id)}
					<div role="group" aria-labelledby="icon-g-{s.id}">
						<h4 id="icon-g-{s.id}" class="sticky top-0 z-10 flex justify-between bg-surface py-2 text-xs font-semibold uppercase tracking-wide text-muted"><span>{t(`icon.g.${s.id}` as Key)}</span><span>{s.icons.length}</span></h4>
						<div class="grid gap-1 pb-3 pt-1.5" style="grid-template-columns:repeat(auto-fill,minmax(44px,1fr))">
							{#each s.icons as k (k)}
								{@const Icon = CATEGORY_ICONS[k]}
								<button type="button" role="radio" data-icon={k} aria-checked={picked === k} aria-label={label(k)} tabindex={stop === k ? 0 : -1} class="relative grid size-11 place-items-center justify-self-center rounded-lg {picked === k ? 'bg-surface2 ring-2 ring-acc' : 'text-muted hover:text-ink'}" onclick={() => ((picked = k), (cur = k))} onkeydown={(e) => onkey(e, k)} onfocus={() => (cur = k)}>
									<Icon class="size-5" aria-hidden="true" />
									{#if picked === k}<span class="absolute -right-1 -top-1 grid size-4 place-items-center rounded-full bg-acc text-white"><Check class="size-3" aria-hidden="true" /></span>{/if}
								</button>
							{/each}
						</div>
					</div>
				{/each}
			</div>
		{/if}
	</div>
	<div class="flex justify-end gap-2 border-t border-line/60 px-4 py-3 sm:px-5">
		<button type="button" class="min-h-11 rounded-lg border border-line px-4 text-sm font-semibold" onclick={() => dialog.close()}>{t('common.cancel')}</button>
		<button type="button" class="inline-flex min-h-11 items-center rounded-lg bg-acc px-4 text-sm font-semibold text-white disabled:opacity-50" disabled={!picked} onclick={use}>{t('icon.use')}</button>
	</div>
</dialog>
