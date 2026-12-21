<script lang="ts">
	import { CalendarClock, CircleCheck, Pencil, Trash2, Undo2 } from '@lucide/svelte';
	import type { Schemas } from '#lib/api.ts';
	import { dateLabel } from '#lib/date.ts';
	import { i18n, t } from '#lib/i18n.svelte.ts';
	import { formatMoney } from '#lib/money.ts';
	import InstallmentChip from './InstallmentChip.svelte';

	// The plan card of an entry's sheet: progress, total/remaining from the API, and the plan actions.
	let { entry, plan, writable, onpayoff, onedit, ondelete, onundo }: { entry: Schemas['EntryOut']; plan: Schemas['PlanOut'] | null; writable: boolean; onpayoff: () => void; onedit: () => void; ondelete: () => void; onundo: () => void } = $props();
	const inst = $derived(entry.installment!);
	const money = (v: string) => formatMoney(v, entry.currency, i18n.lang);
	const cuotas = $derived((plan?.entries ?? []).filter((e) => e.installment && e.installment.no >= 1));
	const paid = $derived(cuotas.filter((e) => !e.planned).length);
	const next = $derived(cuotas.find((e) => e.planned));
	const last = $derived(cuotas.at(-1));
	const btn = 'inline-flex min-h-11 items-center justify-center gap-2 rounded-lg px-4 text-sm font-semibold';
</script>

<div class="space-y-3 rounded-xl border border-line bg-surface p-3" data-testid="plan-card">
	<div class="flex items-center justify-between gap-2">
		<span class="inline-flex items-center gap-2 font-semibold"><CalendarClock class="size-5 text-acct" aria-hidden="true" />{t(inst.no === 0 ? 'inst.payoff_card' : 'inst.card_title')}</span>
		<InstallmentChip {entry} />
	</div>
	{#if plan?.commission && plan.commission.value !== '0'}
		<div class="num text-sm">
			<p>{t('inst.breakdown', { price: money(plan.purchase_price), fee: money(plan.commission_amount) })}{plan.commission.percent ? ` (${plan.commission.value}%)` : ''}</p>
			<p class="text-muted">{plan.commission.upfront ? t('inst.upfront') : t('inst.spread')}</p>
		</div>
	{/if}
	{#if inst.no === 0}
		<p class="text-sm text-muted">{t('inst.payoff_card_text', { date: plan?.paid_off_on ? dateLabel(plan.paid_off_on, i18n.lang) : '' })}</p>
		{#if writable}<button type="button" class="{btn} w-full border border-line bg-surface2" onclick={onundo}><Undo2 class="size-4" aria-hidden="true" />{t('inst.undo')}</button>{/if}
	{:else}
		<div class="h-2 overflow-hidden rounded-full bg-surface2" role="img" aria-label={t('inst.progress', { paid: String(paid), n: String(inst.n) })}>
			<div class="h-full bg-incf" style="width:{plan ? Math.round((paid / inst.n) * 100) : 0}%"></div>
		</div>
		<p class="num text-sm"><span class="font-semibold">{t('inst.total_left', { total: money(inst.total), left: money(inst.remaining_after) })}</span></p>
		{#if plan && last}
			<p class="text-xs text-muted">{next ? t('inst.paid_next', { paid: String(paid), n: String(inst.n), next: dateLabel(next.occurred_local.slice(0, 10), i18n.lang), last: dateLabel(last.occurred_local.slice(0, 10), i18n.lang) }) : t('inst.paid_last', { paid: String(paid), n: String(inst.n), last: dateLabel(last.occurred_local.slice(0, 10), i18n.lang) })}</p>
		{/if}
		{#if writable}
			<div class="flex flex-col gap-2 sm:flex-row">
				{#if !plan?.paid_off_on}<button type="button" class="{btn} flex-1 border border-line bg-surface2" onclick={onpayoff}><CircleCheck class="size-4" aria-hidden="true" />{t('inst.payoff_btn')}</button>{/if}
				<button type="button" class="{btn} flex-1 border border-line" onclick={onedit}><Pencil class="size-4" aria-hidden="true" />{t('inst.edit_plan')}</button>
			</div>
			<button type="button" class="{btn} w-full border border-exp text-exp" onclick={ondelete}><Trash2 class="size-4" aria-hidden="true" />{t('inst.delete_plan')}</button>
		{/if}
	{/if}
</div>
