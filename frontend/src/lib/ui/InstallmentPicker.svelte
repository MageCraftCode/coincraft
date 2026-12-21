<script lang="ts">
	import type { Schemas } from '#lib/api.ts';
	import { Minus, Plus } from '@lucide/svelte';
	import { i18n, t } from '#lib/i18n.svelte.ts';
	import { addMonths, shortDate, installmentPreview } from '#lib/installments.ts';
	import { formatMoney } from '#lib/money.ts';

	import type { Snippet } from 'svelte';
	// Stepper + quick chips + preview of what will be created. `total` is the purchase total as a decimal string.
	let { commission = $bindable(), n = $bindable(12), total, currency, first, range, children }: { commission: Schemas['Commission'] | undefined; n: number; total: string | null; currency: string; first: string; range: 'range_new' | 'range_convert'; children?: Snippet } = $props();
	const split = $derived(total && currency ? installmentPreview(total, n, commission) : null);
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
	<label class="flex min-h-11 items-center gap-2 text-sm font-semibold">
		<input type="checkbox" class="size-5 accent-acc" checked={!!commission} onchange={(e) => commission = e.currentTarget.checked ? { value: '', percent: false, upfront: false } : undefined} />
		{t('inst.add_fee')}
	</label>
	{#if commission}
		<div class="grid grid-cols-2 gap-2 text-sm">
			<select class="min-h-11 rounded-lg bg-surface2 px-2" aria-label={t('inst.fee_type')} bind:value={commission.percent}>
				<option value={false}>{t('inst.fixed', { currency })}</option>
				<option value={true}>{t('inst.percent')}</option>
			</select>
			<input class="num min-h-11 min-w-0 rounded-lg bg-surface2 px-3" inputmode="decimal" aria-label={t('inst.fee_value')} placeholder={commission.percent ? '%' : currency} value={commission.value} oninput={(e) => { if (commission) commission.value = e.currentTarget.value.replace(',', '.'); }} />
			<select class="col-span-2 min-h-11 rounded-lg bg-surface2 px-2" aria-label={t('inst.timing')} bind:value={commission.upfront}>
				<option value={false}>{t('inst.spread')}</option>
				<option value={true}>{t('inst.upfront')}</option>
			</select>
		</div>
	{/if}
	{#if split}
		<div class="rounded-xl bg-surface2 p-3 ring-1 ring-acc/50" role="status">
			{#if commission && total}
				<p class="num text-sm">{t('inst.breakdown', { price: money(total), fee: money(split.fee) })}</p>
				<p class="num font-semibold">{t('inst.payable', { total: money(split.total) })}</p>
				<p class="num text-sm">{t('inst.first_payment', { amount: money(split.first) })}</p>
				{#if n > 2}<p class="num text-sm">{t('inst.middle', { n: String(n - 2), amount: money(split.cuota) })}</p>{/if}
				<p class="num text-sm">{t('inst.final_payment', { amount: money(split.last) })}</p>
			{:else}
			<p class="num text-lg font-semibold leading-snug"><span>{t('inst.preview', { n: String(n), amount: money(split.cuota) })}</span> <span class="text-sm font-medium text-muted">{t('inst.preview_last', { amount: money(split.last) })}</span></p>
			{/if}
			{#if dates}<p class="mt-1 text-xs text-muted">{t(`inst.${range}`, dates)}</p>{/if}
		</div>
	{:else if total}
		<p role="status" class="text-sm text-exp">{commission ? t('inst.invalid_fee') : t('err.installment_too_small')}</p>
	{/if}
</div>
