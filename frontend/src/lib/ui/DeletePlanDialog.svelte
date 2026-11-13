<script lang="ts">
	import Busy from '#lib/ui/Busy.svelte';
	import { Trash2, TriangleAlert } from '@lucide/svelte';
	import { client, codeOf, ok, type Schemas } from '#lib/api.ts';
	import { errorText, i18n, t } from '#lib/i18n.svelte.ts';
	import { sumAmounts } from '#lib/installments.ts';
	import { formatMoney, unsigned } from '#lib/money.ts';
	import PlanDialog from './PlanDialog.svelte';

	// Delete plan: every entry of the plan, past and future.
	let { plan, name, ondeleted, onclose }: { plan: Schemas['PlanOut']; name: string; ondeleted: () => void | Promise<void>; onclose: () => void } = $props();
	let error = $state(''),
		busy = $state(false);
	const past = $derived(plan.entries.filter((e) => !e.planned));
	const money = (v: string) => formatMoney(v, plan.currency, i18n.lang);
	async function remove() {
		if (busy) return;
		busy = true;
		error = '';
		try {
			await ok(client.DELETE('/installment-plans/{id}', { params: { path: { id: plan.id } } }));
			await ondeleted();
		} catch (err) {
			error = errorText(codeOf(err));
			busy = false;
		}
	}
	const row = 'flex justify-between gap-4 text-sm';
</script>

<PlanDialog title={t('inst.delete_title')} {error} {onclose}>
	<p class="text-sm">{t('inst.delete_body', { n: String(plan.entries.length), name, past: String(past.length), future: String(plan.entries.length - past.length) })}</p>
	<div class="space-y-1.5 rounded-xl bg-surface2 p-3">
		<div class={row}><span class="text-muted">{t('inst.delete_total')}</span><span class="num text-right">{money(plan.total)}</span></div>
		<div class={row}><span class="text-muted">{t('inst.delete_recorded')}</span><span class="num text-right">{money(unsigned(sumAmounts(past.map((e) => e.amount))))}</span></div>
	</div>
	<div class="flex gap-3 rounded-xl border border-exp/50 bg-exp/10 p-3 text-sm"><TriangleAlert class="mt-0.5 size-5 shrink-0 text-exp" aria-hidden="true" /><p>{t('inst.delete_warn')}</p></div>
	{#snippet actions()}
		<button type="button" disabled={busy} class="inline-flex min-h-11 items-center justify-center gap-2 rounded-lg bg-expf px-4 text-sm font-semibold text-white disabled:opacity-55" onclick={remove} aria-busy={busy}><Busy busy={busy} label={t('common.working')}><Trash2 class="size-4" aria-hidden="true" />{t('inst.delete_plan')}</Busy></button>
	{/snippet}
</PlanDialog>
