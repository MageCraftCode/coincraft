<script lang="ts">
	import { Minus, Plus } from '@lucide/svelte';
	import { i18n, t } from '#lib/i18n.svelte.ts';
	import { addMonths, shortDate, splitCuotas } from '#lib/installments.ts';
	import { formatMoney } from '#lib/money.ts';

	import type { Snippet } from 'svelte';
	// Stepper + quick chips + preview of what will be created. `total` is the purchase total as a decimal string.
	let { n = $bindable(12), total, currency, first, range, children }: { n: number; total: string | null; currency: string; first: string; range: 'range_new' | 'range_convert'; children?: Snippet } = $props();
	const split = $derived(total && currency ? splitCuotas(total, n) : null);
	const money = (v: string) => formatMoney(v, currency, i18n.lang);
	const set = (v: number) => (n = Math.min(60, Math.max(2, Math.round(v) || 2)));
	const dates = $derived(/^\d{4}-\d\d-\d\d$/.test(first) ? { from: shortDate(first), to: shortDate(addMonths(first, n - 1)) } : null);
	const btn = 'grid size-11 place-items-center rounded-lg bg-surface2 disabled:opacity-55';
</script>

<div class="space-y-2">
	<div class="flex items-center gap-2">
		<button type="button" class={btn} disabled={n <= 2} aria-label={t('inst.less')} onclick={() => set(n - 1)}><Minus class="size-5" aria-hidden="true" /></button>
		<label class="flex min-h-11 flex-1 items-center justify-center gap-2 rounded-lg bg-surface2 px-3">
			<input aria-label={t('inst.count')} inputmode="numeric" value={n} onchange={(e) => set(Number(e.currentTarget.value))} class="num w-12 bg-transparent text-center text-xl font-semibold outline-none" />
			<span class="text-sm text-muted">{t('inst.unit')}</span>
		</label>
		<button type="button" class={btn} disabled={n >= 60} aria-label={t('inst.more')} onclick={() => set(n + 1)}><Plus class="size-5" aria-hidden="true" /></button>
	</div>
	<div class="flex flex-wrap gap-2" role="group" aria-label={t('inst.shortcuts')}>
		{#each [3, 6, 12, 18, 24] as x (x)}
			<button type="button" aria-pressed={x === n} class="num min-h-9 rounded-full px-3.5 text-sm {x === n ? 'bg-acc font-semibold text-white' : 'bg-surface2 text-muted'}" onclick={() => set(x)}>{x}</button>
		{/each}
	</div>
	<p class="text-xs text-muted">{t('inst.hint')}</p>
	{@render children?.()}
	{#if split}
		<div class="rounded-xl bg-surface2 p-3 ring-1 ring-acc/50" role="status">
			<p class="num text-lg font-semibold leading-snug"><span>{t('inst.preview', { n: String(n), amount: money(split.cuota) })}</span> <span class="text-sm font-medium text-muted">{t('inst.preview_last', { amount: money(split.last) })}</span></p>
			{#if dates}<p class="mt-1 text-xs text-muted">{t(`inst.${range}`, dates)}</p>{/if}
		</div>
	{:else if total}
		<p role="status" class="text-sm text-exp">{t('err.installment_too_small')}</p>
	{/if}
</div>
