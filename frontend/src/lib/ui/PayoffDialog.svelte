<script lang="ts">
	import Busy from '#lib/ui/Busy.svelte';
	import { untrack } from 'svelte';
	import { Calendar, ChevronDown, TriangleAlert } from '@lucide/svelte';
	import { client, codeOf, ok, type Schemas } from '#lib/api.ts';
	import { dateLabel, localInputNow } from '#lib/date.ts';
	import { errorText, i18n, t } from '#lib/i18n.svelte.ts';
	import { sumAmounts } from '#lib/installments.ts';
	import { difference, formatMoney, unsigned } from '#lib/money.ts';
	import PlanDialog from './PlanDialog.svelte';

	// Early payoff: cuotas dated after the chosen day are replaced by one expense for what is left.
	let { plan, name, timezone, onpaid, onclose }: { plan: Schemas['PlanOut']; name: string; timezone: string; onpaid: () => void | Promise<void>; onclose: () => void } = $props();
	const today = untrack(() => localInputNow(timezone).slice(0, 10));
	let date = $state(untrack(() => (today < plan.first_date ? plan.first_date : today))),
		error = $state(''),
		busy = $state(false);
	const cuotas = $derived(plan.entries.filter((e) => e.installment && e.installment.no >= 1));
	// Same rule as the server: a cuota is kept when its local date is on or before the payment day.
	const kept = $derived(cuotas.filter((e) => e.occurred_local.slice(0, 10) <= date));
	const left = $derived(cuotas.length - kept.length);
	const paid = $derived(unsigned(sumAmounts(kept.map((e) => e.amount))));
	const owed = $derived(difference(plan.total, kept.map((e) => unsigned(e.amount))));
	const valid = $derived(left > 0 && date >= plan.first_date && owed !== '0.0000' && !owed.startsWith('-'));
	const money = (v: string) => formatMoney(v, plan.currency, i18n.lang);
	async function pay() {
		if (!valid || busy) return;
		busy = true;
		error = '';
		try {
			await ok(client.POST('/installment-plans/{id}/payoff', { params: { path: { id: plan.id } }, body: { date } }));
			await onpaid();
		} catch (err) {
			error = errorText(codeOf(err));
			busy = false;
		}
	}
	const row = 'flex justify-between gap-4 text-sm';
</script>

<PlanDialog title={t('inst.payoff_title')} {error} {onclose}>
	<p class="text-sm text-muted">{t('inst.payoff_intro', { name, total: money(plan.total), n: String(plan.n), paid: String(kept.length) })}</p>
	<div>
		<p class="mb-1.5 block text-sm font-semibold">{t('inst.payoff_date')}</p>
		<label class="relative flex min-h-11 w-full items-center gap-3 rounded-lg bg-surface2 px-3 text-sm focus-within:outline focus-within:outline-2 focus-within:outline-acct">
			<Calendar class="size-5 text-muted" aria-hidden="true" /><span class="num flex-1" aria-hidden="true">{dateLabel(date, i18n.lang)}{date === today ? ` · ${t('inst.today')}` : ''}</span><ChevronDown class="size-4 text-muted" aria-hidden="true" />
			<input type="date" required min={plan.first_date} aria-label={t('inst.payoff_date')} bind:value={date} onclick={(e) => e.currentTarget.showPicker?.()} class="absolute inset-0 size-full cursor-pointer opacity-0" />
		</label>
	</div>
	<div class="space-y-1.5 rounded-xl bg-surface2 p-3">
		<div class={row}><span class="text-muted">{kept.length ? t('inst.paid_row', { k: String(kept.length) }) : t('inst.paid_row_none')}</span><span class="num text-right">{money(paid)}</span></div>
		<div class={row}><span class="text-muted">{t('inst.future_row', { from: String(kept.length + 1), n: String(plan.n), count: String(left) })}</span><span class="num text-right">{money(owed)}</span></div>
	</div>
	{#if valid}
		<div class="flex gap-3 rounded-xl border border-warn/50 bg-warn/10 p-3 text-sm"><TriangleAlert class="mt-0.5 size-5 shrink-0 text-warn" aria-hidden="true" /><p class="num font-semibold">{t('inst.payoff_warn', { amount: money(owed), count: String(left) })}</p></div>
		<p class="text-xs text-muted">{t('inst.payoff_note', { label: t('inst.chip_payoff', { paid: String(kept.length), n: String(plan.n) }) })}</p>
	{:else}
		<p role="status" class="text-sm text-exp">{errorText('nothing_to_pay_off')}</p>
	{/if}
	{#snippet actions()}
		<button type="button" disabled={!valid || busy} class="inline-flex min-h-11 items-center justify-center gap-2 rounded-lg bg-expf px-4 text-sm font-semibold text-white disabled:opacity-55" onclick={pay} aria-busy={busy}><Busy busy={busy} label={t('common.working')}>{t('inst.payoff_go', { amount: money(owed) })}</Busy></button>
	{/snippet}
</PlanDialog>
