<script lang="ts">
	import Loader from '#lib/ui/Loader.svelte';
	import { ChartColumn, Split } from '@lucide/svelte';
	import { page } from '$app/state';
	import { dayLabel } from '#lib/entries.ts';
	import { errorText, i18n, t } from '#lib/i18n.svelte.ts';
	import { formatMoney, unsigned } from '#lib/money.ts';
	import { period, rangeLabel, rangeText, setMonth } from '#lib/period.svelte.ts';
	import { loadSummary, summary } from '#lib/summary.svelte.ts';
	import DayChart from '#lib/ui/DayChart.svelte';
	import EntryList from '#lib/ui/EntryList.svelte';
	import EntryRow from '#lib/ui/EntryRow.svelte';
	import NoticeCards from '#lib/ui/NoticeCards.svelte';
	import River from '#lib/ui/River.svelte';
	import { offlineState } from '#lib/offline/state.svelte.ts';
	import { offlineTimestamp } from '#lib/offline/time.ts';

	const KEY = 'pw.resumen.chart';
	const load = () => {
		try {
			return localStorage.getItem(KEY) === 'river' ? 'river' : 'bars';
		} catch {
			return 'bars'; // blocked storage: the choice lives in memory only
		}
	};
	let chart = $state<'bars' | 'river'>(load());
	function pick(c: 'bars' | 'river') {
		chart = c;
		try {
			localStorage.setItem(KEY, c);
		} catch {
			// ignored on purpose
		}
	}

	// The monthly report's link: show that month.
	const linked = page.url.searchParams.get('month');
	if (linked && /^\d{4}-(0[1-9]|1[0-2])$/.test(linked)) setMonth(linked);

	const data = $derived(summary.data);
	const money = (v: string) => formatMoney(v, data?.currency ?? 'CRC', i18n.lang);
	const over = $derived(!!data && data.left.startsWith('-'));

</script>

{#snippet legend(color: string, text: string)}<span class="inline-flex items-center gap-1"><span class="size-2.5 rounded-full {color}"></span>{text}</span>{/snippet}

<EntryList kind="expense">
	{#snippet home({ recent, categories, open, loading, error, retry })}
		<div class="mx-auto max-w-4xl p-4 lg:p-8">
			<NoticeCards />
			{#if data}
				{#if summary.cachedAt && offlineState.cachedProfile}<p class="mb-2 text-xs text-muted">{t('offline.cached_as_of', { date: offlineTimestamp(summary.cachedAt, offlineState.cachedProfile.timezone, i18n.lang) })}</p>{/if}
				{#if period.month}<p class="mb-1 text-sm text-muted" data-testid="resumen-period"><span class="font-semibold text-ink">{rangeLabel(i18n.lang)}</span> · {rangeText(i18n.lang)}</p>{/if}
				<p data-testid="headline" class="num text-3xl font-semibold lg:text-4xl {over ? 'text-exp' : 'text-inc'}">
					{money(unsigned(data.left))} <span class="text-xl font-medium">{t(over ? 'resumen.over' : 'resumen.available')}</span>
				</p>
				<p class="mt-1 text-sm text-muted">{t('resumen.spent', { amount: money(data.expenses) })}</p>
				{#if data.missing_rate > 0}<p class="mt-2 text-sm text-muted">{data.missing_rate === 1 ? t('resumen.no_rate_one') : t('resumen.no_rate_other', { n: String(data.missing_rate) })}</p>{/if}

				<div role="group" aria-label={t('resumen.chart')} class="mb-2 mt-6 flex justify-end gap-1">
					{#each [['bars', ChartColumn, 'resumen.bars'], ['river', Split, 'resumen.river']] as const as [key, Icon, label] (key)}
						<button type="button" aria-pressed={chart === key} aria-label={t(label)} class="grid size-11 place-items-center rounded-lg {chart === key ? 'bg-surface2 text-ink ring-1 ring-acc' : 'text-muted'}" onclick={() => pick(key)}><Icon class="size-5" aria-hidden="true" /></button>
					{/each}
				</div>
				<div class="rounded-xl border border-line/60 bg-surface p-4">
					{#if chart === 'river'}<River incomes={data.incomes} expenses={data.expenses} currency={data.currency} />{:else}<DayChart days={data.days} today={data.today} currency={data.currency} />
						{#if data.days.some((d) => d.date === data.today)}<div class="mt-2 flex justify-center"><span class="rounded-full bg-surface2 px-3 py-1 text-xs font-semibold">{dayLabel(data.today, data.today, i18n.lang)}</span></div>{/if}
					{/if}
				</div>
				<div class="mt-3 flex flex-wrap gap-4 text-xs text-muted">
					{#if chart === 'river'}
						{@render legend('bg-incf', t('resumen.legend_income'))}{@render legend('bg-expf', t('resumen.expenses'))}<span>{t('resumen.width_note')}</span>
					{:else}
						{@render legend('bg-expf', t('resumen.expenses'))}{@render legend('bg-incf', t('resumen.income'))}<span>{t('resumen.off_scale')}</span>{#if data.days.some((d, i) => i > 0 && d.date.slice(0, 7) !== data.days[i - 1].date.slice(0, 7))}<span>{t('resumen.month_divider')}</span>{/if}
					{/if}
				</div>

				<div class="-mx-2 mt-2 lg:hidden">
					<h2 class="mx-2 mt-4 text-sm font-semibold text-muted">{t('resumen.recent')}</h2>
					{#if loading}<Loader size="md" label={t('common.loading')} />
					{:else if error}
						<p role="alert" class="mx-2 mt-2 text-exp">{error}</p>
						<button type="button" class="mx-2 mt-2 min-h-11 rounded-lg border border-line px-4 font-semibold" onclick={retry}>{t('common.retry')}</button>
					{:else if recent.length}
						<ul class="mx-2 mt-2 divide-y divide-line/60 overflow-hidden rounded-xl border border-line/60 bg-surface">
							{#each recent as e (e.id)}<li><EntryRow entry={e} category={categories.find((c) => c.id === e.category?.id)} onopen={open} /></li>{/each}
						</ul>
					{:else}<p class="mx-2 mt-2 text-muted">{t('lists.empty')}</p>{/if}
					<a href="/expenses" class="block py-4 text-center text-sm font-semibold text-acct">{t('resumen.all_expenses')}</a>
				</div>
			{:else if summary.error}
				<p role={summary.error === 'offline_summary_unavailable' ? 'status' : 'alert'} class="text-muted">{summary.error === 'offline_not_downloaded' ? t('offline.not_downloaded') : summary.error === 'offline_summary_unavailable' ? t('offline.summary_unavailable') : errorText(summary.error)}</p>
				{#if summary.error === 'offline_summary_unavailable' && recent.length}
					<ul class="mt-3 divide-y divide-line/60 overflow-hidden rounded-xl border border-line/60 bg-surface">
						{#each recent as e (e.id)}<li><EntryRow entry={e} category={categories.find((c) => c.id === e.category?.id)} onopen={open} /></li>{/each}
					</ul>
				{:else}<button type="button" class="mt-2 min-h-11 rounded-lg border border-line px-4 font-semibold" onclick={() => void loadSummary()}>{t('common.retry')}</button>{/if}
			{:else}<Loader size="lg" label={t('common.loading')} />{/if}
			<div class="h-28"></div>
		</div>
	{/snippet}
</EntryList>
