<script lang="ts">
	import { ArrowUp } from '@lucide/svelte';
	import type { Schemas } from '#lib/api.ts';
	import { dayShort } from '#lib/entries.ts';
	import { dayAxis, dayScale } from '#lib/dayScale.ts';
	import { i18n, t } from '#lib/i18n.svelte.ts';
	import { difference, formatMoney, unsigned } from '#lib/money.ts';

	let { days, today, currency }: { days: Schemas['DayOut'][]; today: string; currency: string } = $props();
	const H = 200;
	const past = (d: Schemas['DayOut']) => d.date <= today;
	const hasPlanned = (d: Schemas['DayOut']) => d.planned_expenses != null || d.planned_incomes != null;
	const hasAmounts = (d: Schemas['DayOut']) => past(d) || hasPlanned(d);
	// Number() only sizes the bars; every amount shown comes from the backend's decimal strings.
	const scale = $derived(dayScale(days.flatMap((d) => [Number(d.expenses), Number(d.incomes)]), H));
	const size = (s: string) => scale.size(Number(s));
	const fade = (s: string) => scale.fade(Number(s));
	const over = (s: string) => scale.over(Number(s));

	const monthName = (date: string) => new Intl.DateTimeFormat(i18n.lang === 'es' ? 'es-CR' : 'en-US', { month: 'short', timeZone: 'UTC' }).format(new Date(`${date}T00:00:00Z`)).replace('.', '');
	const axis = $derived(dayAxis(days.map((d) => d.date), monthName));
	const spans = $derived(axis.some((a) => a.divider));

	let picked = $state<string | null>(null);
	// Until the user picks a day the tooltip rests on today (or the last past day of another month).
	const sel = $derived(days.find((d) => d.date === picked) ?? days.findLast(past) ?? days[0]);
	const selIndex = $derived(days.indexOf(sel));

	const label = (date: string) => dayShort(date, i18n.lang);
	const money = (s: string) => formatMoney(s, currency, i18n.lang);
	const net = $derived(difference(sel.incomes, [sel.expenses]));

	let cols: HTMLElement;
	function focusDay(date: string) {
		picked = date;
		queueMicrotask(() => cols.querySelector<HTMLElement>(`[data-d="${date}"]`)?.focus());
	}
	function key(e: KeyboardEvent) {
		const next = { ArrowLeft: days[selIndex - 1], ArrowRight: days[selIndex + 1], Home: days[0], End: days[days.length - 1] }[e.key];
		if (!next) return;
		e.preventDefault();
		focusDay(next.date);
	}
	// A day is ~11 px wide on a phone, so the whole chart answers to the finger: the day under the pointer x is picked (tap or drag).
	function point(e: PointerEvent) {
		const r = cols.getBoundingClientRect();
		const d = days[Math.min(days.length - 1, Math.max(0, Math.floor(((e.clientX - r.left) / r.width) * days.length)))];
		if (d) picked = d.date;
	}
	// Opposite side of the column so the tooltip never covers its bars; clamped inside the chart.
	const mid = $derived(((selIndex + 0.5) / days.length) * 100);
	const tipSide = $derived(mid < 50 ? `left:min(calc(${mid}% + 16px), calc(100% - 11rem))` : `right:min(calc(${100 - mid}% + 16px), calc(100% - 11rem))`);
</script>

{#snippet bar(s: string, kind: 'exp' | 'inc', planned: boolean)}
	<div class="relative flex h-full min-w-[3px] max-w-1.5 flex-1 flex-col items-center justify-end lg:max-w-3">
		{#if over(s)}<span class="mb-px {kind === 'exp' ? 'text-exp' : 'text-inc'}"><ArrowUp class="size-2.5 lg:size-3" aria-hidden="true" /></span>{/if}
		<div data-testid="bar" data-kind={kind} data-filled={size(s) > 0} class="w-full rounded-t-full {kind === 'exp' ? 'bg-expf' : 'bg-incf'}" style="height:{size(s)}px;opacity:{fade(s) * (planned ? 0.5 : 1)}"></div>
	</div>
{/snippet}

<div class="relative">
	<!-- svelte-ignore a11y_no_noninteractive_element_interactions: arrow keys bubble up from the focusable day buttons -->
	<div bind:this={cols} role="group" aria-label={t('resumen.day_chart')} class="flex gap-px lg:gap-1.5" style="touch-action:pan-y" onkeydown={key} onpointerdown={point} onpointermove={point}>
		{#each days as d, i (d.date)}
			{@const ax = axis[i]}
			{@const day = Number(d.date.slice(8))}
			{@const isPlannedDay = !past(d) && hasPlanned(d)}
			{@const amounts = t('resumen.day_amounts', { day: label(d.date), expenses: money(d.expenses), incomes: money(d.incomes) })}
			<button
				type="button"
				data-d={d.date}
				data-today={d.date === today ? '' : undefined}
				aria-current={d.date === today ? 'date' : undefined}
				aria-pressed={d === sel}
				aria-label={hasAmounts(d) ? amounts + (hasPlanned(d) ? ` · ${t('resumen.includes_planned')}` : '') : `${label(d.date)}: ${t('resumen.no_data')}`}
				tabindex={d === sel ? 0 : -1}
				class="relative flex min-w-0 flex-1 flex-col items-center justify-end rounded-md {spans ? 'pb-3.5' : ''} {d === sel ? 'bg-surface2' : ''}"
				style="height:{H + (spans ? 56 : 40)}px"
				onclick={() => (picked = d.date)}
			>
				{#if ax.divider}<span aria-hidden="true" data-testid="month-divider" class="absolute inset-y-0 -left-px border-l border-dashed border-line"></span>{/if}
				{#if d.date === today}<span class="absolute inset-y-0 left-1/2 w-px bg-ink/50"></span>{/if}
				<span class="flex w-full items-end justify-center gap-px" style="height:{H + 14}px">
					{@render bar(d.expenses, 'exp', isPlannedDay)}{@render bar(d.incomes, 'inc', isPlannedDay)}
				</span>
				<span class="num mt-1 text-[10px] {d.date === today ? 'font-bold text-ink' : 'text-muted'} {ax.label || d.date === today ? '' : 'max-sm:invisible'}">{day}</span>
				{#if ax.tag}<span aria-hidden="true" class="absolute bottom-0 left-1/2 -translate-x-1/2 text-[10px] font-bold leading-none text-muted">{ax.tag}</span>{/if}
			</button>
		{/each}
	</div>
	<div role="status" aria-live="off" class="pointer-events-none absolute top-1 z-10 w-44 space-y-1.5 rounded-lg border border-line bg-bg p-3 text-xs shadow-lg shadow-black/40" style={tipSide}>
		<p class="text-sm font-semibold">{label(sel.date)}</p>
		{#if !hasAmounts(sel)}<p class="text-muted">{t('resumen.no_data')}</p>{:else}
		{#if hasPlanned(sel)}<p class="text-muted">{t('resumen.includes_planned')}</p>{/if}
		<div class="flex items-center justify-between gap-4"><span class="inline-flex items-center gap-1.5 text-muted"><span class="size-2.5 rounded-full bg-expf"></span>{t('resumen.expenses')}</span><span class="num font-semibold text-exp">{money(sel.expenses)}</span></div>
		<div class="flex items-center justify-between gap-4"><span class="inline-flex items-center gap-1.5 text-muted"><span class="size-2.5 rounded-full bg-incf"></span>{t('resumen.income')}</span><span class="num font-semibold text-inc">{money(sel.incomes)}</span></div>
		<div class="border-t border-line/70 pt-1.5"><div class="flex items-center justify-between gap-4"><span class="text-muted">{t('resumen.net')}</span><span class="num font-semibold {net.startsWith('-') ? 'text-exp' : 'text-inc'}">{net.startsWith('-') ? '−' : '+'}{money(unsigned(net))}</span></div></div>
		{#if over(sel.expenses) || over(sel.incomes)}<p class="text-muted">{t('resumen.off_scale_tip')}</p>{/if}
		{/if}
	</div>
</div>
