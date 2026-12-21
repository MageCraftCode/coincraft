<script lang="ts">
	import Busy from '#lib/ui/Busy.svelte';
	import { untrack } from 'svelte';
	import { Calendar, CalendarClock, ChevronDown } from '@lucide/svelte';
	import { client, codeOf, ok, type Schemas } from '#lib/api.ts';
	import { dateLabel } from '#lib/date.ts';
	import { errorText, i18n, t } from '#lib/i18n.svelte.ts';
	import { installmentPreview } from '#lib/installments.ts';
	import { formatMoney, unsigned } from '#lib/money.ts';
	import InstallmentPicker from './InstallmentPicker.svelte';
	import PlanDialog from './PlanDialog.svelte';

	// Convert an existing expense into a plan: the entry itself becomes installment 1.
	let { entry, onconverted, onclose }: { entry: Schemas['EntryOut']; onconverted: (plan: Schemas['PlanOut']) => void | Promise<void>; onclose: () => void } = $props();
	const key = crypto.randomUUID();
	let n = $state(12),
		commission = $state<Schemas['Commission']>(),
		first = $state(untrack(() => entry.occurred_local.slice(0, 10))),
		error = $state(''),
		busy = $state(false);
	const total = $derived(unsigned(entry.amount));
	const valid = $derived(!!installmentPreview(total, n, commission) && /^\d{4}-\d\d-\d\d$/.test(first));
	async function convert() {
		if (!valid || busy) return;
		busy = true;
		error = '';
		try {
			await onconverted(await ok(client.POST('/entries/{id}/installments', { params: { path: { id: entry.id } }, body: { installments: n, commission, first_date: first, idempotency_key: key } })));
		} catch (err) {
			error = errorText(codeOf(err));
			busy = false;
		}
	}
</script>

<PlanDialog title={t('inst.convert_title')} {error} {onclose}>
	<p class="text-sm text-muted">{t('inst.convert_intro', { amount: formatMoney(total, entry.currency, i18n.lang) })}</p>
	<div>
		<p class="mb-1.5 block text-sm font-semibold">{t('inst.count')}</p>
		<InstallmentPicker bind:commission bind:n {total} currency={entry.currency} {first} range="range_convert">
			<div class="pt-2">
				<p class="mb-1.5 block text-sm font-semibold">{t('inst.first_date')}</p>
				<label class="relative flex min-h-11 w-full items-center gap-3 rounded-lg bg-surface2 px-3 text-sm focus-within:outline focus-within:outline-2 focus-within:outline-acct">
					<Calendar class="size-5 text-muted" aria-hidden="true" /><span class="num flex-1" aria-hidden="true">{dateLabel(first, i18n.lang)}</span><ChevronDown class="size-4 text-muted" aria-hidden="true" />
					<input type="date" required aria-label={t('inst.first_date')} bind:value={first} onclick={(e) => e.currentTarget.showPicker?.()} class="absolute inset-0 size-full cursor-pointer opacity-0" />
				</label>
			</div>
		</InstallmentPicker>
	</div>
	{#snippet actions()}
		<button type="button" disabled={!valid || busy} class="inline-flex min-h-11 items-center justify-center gap-2 rounded-lg bg-acc px-4 text-sm font-semibold text-white disabled:opacity-55" onclick={convert} aria-busy={busy}><Busy busy={busy} label={t('common.working')}><CalendarClock class="size-4" aria-hidden="true" />{t('inst.convert_go', { n: String(n) })}</Busy></button>
	{/snippet}
</PlanDialog>
