<script lang="ts">
	import type { Schemas } from '#lib/api.ts';
	import { iconFor } from '#lib/categoryIcons.ts';
	import { i18n, t } from '#lib/i18n.svelte.ts';
	import { formatMoney } from '#lib/money.ts';
	import { CalendarClock } from '@lucide/svelte';

	// A rule occurrence the job has not created yet, in the "Planificado" block: same layout as EntryRow, opens the rule.
	let { item, category, onopen }: { item: Schemas['ProjectedOut']; category?: Schemas['CategoryOut']; onopen: (ruleId: string) => void } = $props();
	const Icon = $derived(iconFor(category?.icon));
	const chip = $derived(t(item.freq === 'weekly' ? 'entry.repeat_weekly' : item.freq === 'yearly' ? 'entry.repeat_yearly' : 'entry.repeat_monthly'));
</script>

<button type="button" class="flex w-full items-start gap-3 px-4 py-3 text-left hover:bg-surface2 focus-visible:ring-2 focus-visible:ring-acc" onclick={() => onopen(item.rule_id)}>
	<span class="grid size-10 shrink-0 place-items-center rounded-full text-white" style="background:{category?.color ?? '#64748b'}"><Icon class="size-5" aria-hidden="true" /></span>
	<span class="min-w-0 flex-1">
		<span class="flex flex-wrap items-center gap-x-1.5 gap-y-1">
			<span class="text-[15px] font-semibold">{category?.name ?? t('entries.no_category')}</span>
			<span class="inline-flex shrink-0 items-center gap-1 whitespace-nowrap rounded-full bg-budf/15 px-2 py-0.5 text-xs font-medium text-bud"><CalendarClock class="size-3.5" aria-hidden="true" />{chip}</span>
			{#if item.variable}<span class="rounded-full bg-surface2 px-2 py-0.5 text-xs text-muted">{t('lists.variable')}</span>{/if}
		</span>
		{#if item.description}<span class="block truncate text-sm text-muted">{item.description}</span>{/if}
		<span class="num block text-xs text-muted">{item.date.slice(8)}/{item.date.slice(5, 7)}/{item.date.slice(2, 4)}</span>
	</span>
	<span class="num shrink-0 text-right font-semibold {item.kind === 'expense' ? 'text-exp' : 'text-inc'}">{formatMoney(item.amount, item.currency, i18n.lang)}</span>
</button>
