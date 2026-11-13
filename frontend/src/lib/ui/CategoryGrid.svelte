<script lang="ts">
	import { Ellipsis } from '@lucide/svelte';
	import { iconFor } from '#lib/categoryIcons.ts';
	import { t } from '#lib/i18n.svelte.ts';
	import type { Schemas } from '#lib/api.ts';

	let { categories, value = $bindable(''), disabled = false }: { categories: Schemas['CategoryOut'][]; value: string; disabled?: boolean } = $props();
	const SHOWN = 7;
	let all = $state(false);
	const visible = $derived(all ? categories : categories.slice(0, SHOWN));
	const hidden = $derived(!all && categories.length > SHOWN);
	// A chosen category must never be tucked behind "More".
	$effect(() => {
		if (categories.findIndex((c) => c.id === value) >= SHOWN) all = true;
	});
</script>

<div class="grid grid-cols-4 gap-x-1 gap-y-1" role="radiogroup" aria-label={t('entries.category')}>
	{#each visible as c (c.id)}
		{@const Icon = iconFor(c.icon)}
		{@const on = c.id === value}
		<!-- Tapping the chosen one again clears it: a category is optional. -->
		<button type="button" role="radio" aria-checked={on} {disabled} onclick={() => (value = on ? '' : c.id)} class="flex flex-col items-center gap-1 rounded-xl py-1.5 text-center text-[11px] leading-tight {on ? 'bg-surface2 font-semibold ring-2 ring-acc' : 'text-muted'}">
			<span class="grid size-11 shrink-0 place-items-center rounded-full text-white" style="background:{c.color ?? '#64748b'}"><Icon class="size-5" aria-hidden="true" /></span>
			<span class="line-clamp-2 px-0.5">{c.name}</span>
		</button>
	{/each}
	{#if hidden}
		<button type="button" onclick={() => (all = true)} class="flex flex-col items-center gap-1 rounded-xl py-1.5 text-[11px] text-muted">
			<span class="grid size-11 place-items-center rounded-full border border-dashed border-line"><Ellipsis class="size-5" aria-hidden="true" /></span>{t('entry.more_categories')}
		</button>
	{/if}
</div>
