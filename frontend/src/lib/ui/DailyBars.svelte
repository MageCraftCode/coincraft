<script lang="ts">
	import { ArrowUp } from '@lucide/svelte';
	import type { Schemas } from '#lib/api.ts';
	import { dayLabel } from '#lib/entries.ts';
	import { dayAxis } from '#lib/dayScale.ts';
	import { i18n, t } from '#lib/i18n.svelte.ts';

	let { days, today }: { days: Schemas['DayOut'][]; today: string } = $props();
	const H = 200;
	// Number() only sizes the bars. Past days above the 90th percentile are clipped so one outlier cannot flatten the rest.
	const values = $derived(days.map((d) => (d.date <= today ? Number(d.expenses) : 0)));
	const monthName = (date: string) => new Intl.DateTimeFormat(i18n.lang === 'es' ? 'es-CR' : 'en-US', { month: 'short', timeZone: 'UTC' }).format(new Date(`${date}T00:00:00Z`)).replace('.', '');
	const axis = $derived(dayAxis(days.map((d) => d.date), monthName));
	const spans = $derived(axis.some((a) => a.divider));
	const cap = $derived.by(() => {
		const v = values.filter((x) => x > 0).toSorted((a, b) => a - b);
		return v.length ? v[Math.ceil(v.length * 0.9) - 1] : 1;
	});
</script>

<div class="flex gap-px lg:gap-1.5" role="img" aria-label={days.some((d) => d.date === today) ? `${t('resumen.bars_label')}. ${dayLabel(today, today, i18n.lang)}` : t('resumen.bars_label')}>
	{#each days as d, i (d.date)}
		{@const v = values[i]}
		{@const past = d.date <= today}
		{@const h = past ? Math.max(v ? 6 : 0, (Math.min(v, cap) / cap) * H) : 0}
		{@const day = Number(d.date.slice(8))}
		<div class="relative flex min-w-0 flex-1 flex-col items-center justify-end {spans ? 'pb-3.5' : ''}" style="height:{H + (spans ? 42 : 26)}px" data-today={d.date === today ? '' : undefined}>
			{#if axis[i].divider}<span aria-hidden="true" data-testid="month-divider" class="absolute inset-y-0 -left-px border-l border-dashed border-line"></span>{/if}
			{#if d.date === today}<span class="absolute inset-y-0 left-1/2 w-px bg-ink/50"></span>{/if}
			{#if v > cap}<span class="mb-0.5 text-expf"><ArrowUp class="size-3" aria-hidden="true" /></span>{/if}
			<div data-testid="bar" data-filled={h > 0} class="w-full max-w-3 rounded-t-full bg-expf" style="height:{h}px;opacity:{0.45 + 0.55 * (Math.min(v, cap) / cap)}"></div>
			<span class="num mt-1 text-[10px] {d.date === today ? 'font-bold text-ink' : 'text-muted'} {axis[i].label || d.date === today ? '' : 'max-sm:invisible'}">{day}</span>
			{#if axis[i].tag}<span aria-hidden="true" class="absolute bottom-0 left-1/2 -translate-x-1/2 text-[10px] font-bold leading-none text-muted">{axis[i].tag}</span>{/if}
		</div>
	{/each}
</div>
