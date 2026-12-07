<script lang="ts">
	import type { Schemas } from '#lib/api.ts';
	import { iconFor } from '#lib/categoryIcons.ts';
	import { i18n, t } from '#lib/i18n.svelte.ts';
	import { formatMoney, unsigned } from '#lib/money.ts';
	import { categoryColor } from '#lib/palette.ts';

	let { entry, category, selected = false, onselect }: { entry: Schemas['LocationEntry']; category?: Schemas['CategoryOut']; selected?: boolean; onselect: (id: string) => void } = $props();
	const Icon = $derived(iconFor(category?.icon));
	const name = $derived(entry.category?.name ?? t('entries.no_category'));
	const color = $derived(categoryColor(category?.color));
</script>

<button type="button" class="flex w-full items-start gap-3 px-4 py-3 text-left hover:bg-surface2 focus-visible:ring-2 focus-visible:ring-acc" class:bg-surface2={selected} onclick={() => onselect(entry.id)}>
	<span class="grid size-10 shrink-0 place-items-center rounded-full text-white" style="background:{color}"><Icon class="size-5" aria-hidden="true" /></span>
	<span class="min-w-0 flex-1"><span class="flex flex-wrap items-center gap-x-1.5 gap-y-1"><span class="text-[15px] font-semibold">{name}</span>{#if entry.planned}<span class="rounded-full bg-budf/15 px-2 py-0.5 text-xs font-medium text-bud">{t('planning.planned')}</span>{/if}{#each entry.tags as tag (tag.id)}<span class="rounded-full bg-surface2 px-2 py-0.5 text-xs text-muted">{tag.name}</span>{/each}</span>{#if entry.description}<span class="block truncate text-sm text-muted">{entry.description}</span>{/if}</span>
	<span class="num shrink-0 text-right font-semibold {entry.amount.startsWith('-') ? 'text-exp' : 'text-inc'}">{formatMoney(unsigned(entry.amount), entry.currency, i18n.lang)}</span>
</button>
