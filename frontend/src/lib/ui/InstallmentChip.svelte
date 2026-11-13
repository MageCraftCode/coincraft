<script lang="ts">
	import { CalendarClock } from '@lucide/svelte';
	import type { Schemas } from '#lib/api.ts';
	import { t } from '#lib/i18n.svelte.ts';

	// "Cuota 3/12" (or the early-payoff label) of an installment entry; k and N come from the API.
	let { entry }: { entry: Schemas['EntryOut'] } = $props();
	const inst = $derived(entry.installment);
</script>

{#if inst}
	<span class="inline-flex shrink-0 items-center gap-1 whitespace-nowrap rounded-full bg-budf/15 px-2 py-0.5 text-xs font-medium text-bud"><CalendarClock class="size-3.5" aria-hidden="true" />{inst.no === 0 ? t('inst.chip_payoff', { paid: String(inst.paid), n: String(inst.n) }) : t('inst.chip', { no: String(inst.no), n: String(inst.n) })}</span>
{/if}
