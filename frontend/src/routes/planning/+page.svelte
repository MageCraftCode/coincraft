<script lang="ts">
	import Loader from '#lib/ui/Loader.svelte';
	import { CalendarClock, Check, ChevronLeft, ChevronRight } from '@lucide/svelte';
	import { MediaQuery } from 'svelte/reactivity';
	import { client, codeOf, ok, type Schemas } from '#lib/api.ts';
	import { dateLabel } from '#lib/date.ts';
	import EntryForm from '#lib/EntryForm.svelte';
	import { errorText, i18n, t } from '#lib/i18n.svelte.ts';
	import { me } from '#lib/me.svelte.ts';
	import { formatMoney } from '#lib/money.ts';
	import { currentLabel, labelOf, period } from '#lib/period.svelte.ts';
	import Shell from '#lib/ui/Shell.svelte';
	import Tabs from '#lib/ui/Tabs.svelte';

	type Flow = Schemas['FlowOut'];
	const BACK = 3, AHEAD = 24; // the API's window: 3 months back, 24 ahead
	const desktop = new MediaQuery('min-width: 1024px');
	let data = $state<Schemas['PlanningOut'] | null>(null), loading = $state(true), error = $state(''), futureOnly = $state(false), estimates = $state(true), shift = $state(0), tab = $state('balance'), latest = 0, selected = $state<Schemas['EntryOut'] | null>(null);

	const monthAt = (month: string, delta: number) => { const [year, number] = month.split('-').map(Number); return new Date(Date.UTC(year, number - 1 + delta, 1)).toISOString().slice(0, 7); };
	const current = $derived(me.loaded ? currentLabel(me.timezone, me.monthStartDay) : '');
	const base = $derived(futureOnly ? 0 : -BACK);
	const span = $derived(futureOnly ? 6 : 9);
	const maxShift = $derived(AHEAD - (base + span - 1));
	const start = $derived(current ? monthAt(current, base + shift) : '');
	const money = (value: string) => formatMoney(value, data?.currency ?? 'CRC', i18n.lang);
	const monthName = (month: string, long = false) => new Intl.DateTimeFormat(i18n.lang === 'es' ? 'es-CR' : 'en-US', { month: long ? 'long' : 'short', ...(long ? {} : { year: '2-digit' }), timeZone: 'UTC' }).format(new Date(`${month}-01T00:00:00Z`)).replace('.', '');
	const units = (value: string) => BigInt(value.replace('.', '')); // the API sends 2 decimals
	const dec = (value: bigint) => `${value < 0n ? '-' : ''}${(value < 0n ? -value : value) / 100n}.${String((value < 0n ? -value : value) % 100n).padStart(2, '0')}`;
	const total = (flow: Flow) => units(flow.actual) + units(flow.planned) + units(flow.estimated);

	const months = $derived(data?.months ?? []);
	const shownKinds = $derived(tab === 'expenses' ? ['expenses'] as const : tab === 'incomes' ? ['incomes'] as const : ['incomes', 'expenses'] as const);
	const maximum = $derived(months.flatMap((m) => shownKinds.map((k) => total(m[k]))).reduce((a, b) => (b > a ? b : a), 0n));
	const pct = (value: string) => (maximum === 0n ? 0 : Number((units(value) * 10000n) / maximum) / 100);
	// Geometry only: the balances are drawn from a number scale, every printed amount stays a decimal string.
	const balances = $derived(months.map((m) => Number(units(m.balance)) / 100));
	const low = $derived(Math.min(...balances)), high = $derived(Math.max(...balances));
	const yOf = (value: number) => (high === low ? 50 : 95 - ((value - low) / (high - low)) * 90);
	const xOf = (index: number) => ((index + 0.5) / months.length) * 100;
	const points = $derived(balances.map((value, i) => `${xOf(i).toFixed(2)},${yOf(value).toFixed(2)}`).join(' '));
	const row = (month: string) => months.find((m) => m.month === month);
	const nextMonth = $derived(current ? monthAt(current, 1) : '');
	const upcoming = $derived(data?.upcoming ?? []);
	const upcomingGroups = $derived.by(() => {
		const groups: { month: string; items: typeof upcoming }[] = [];
		for (const item of upcoming) {
			const month = labelOf(item.date);
			const last = groups.at(-1);
			if (last?.month === month) last.items.push(item); else groups.push({ month, items: [item] });
		}
		return groups;
	});
	const pending = $derived(upcoming.filter((item) => item.state === 'to_confirm').length);

	async function load() {
		if (!start) return;
		const mine = ++latest; loading = true;
		try {
			const query = { from: start, months: span, estimates, ...(period.excluded.length ? { exclude: period.excluded.join(',') } : {}) };
			const result = await ok(client.GET('/planning', { params: { query } }));
			if (mine !== latest) return;
			data = result; error = '';
		} catch (err) { if (mine === latest) error = errorText(codeOf(err));
		} finally { if (mine === latest) loading = false; }
	}
	$effect(() => { void load(); });
	// There is no single-entry endpoint: the entry is found in its own day.
	async function open(entryId: string, date: string) {
		try {
			// Its own day: a calendar month would be the wrong period when the financial month starts mid-month.
			const next = new Date(Date.parse(`${date}T00:00:00Z`) + 864e5).toISOString().slice(0, 10);
			const day = await ok(client.GET('/entries', { params: { query: { from: date, to: next } } }));
			selected = day.find((e) => e.id === entryId) ?? null;
		} catch (err) { error = errorText(codeOf(err)); }
	}
	const range = (future: boolean) => { futureOnly = future; shift = 0; };
	async function confirm(entryId: string) {
		try { await ok(client.PATCH('/entries/{id}', { params: { path: { id: entryId } }, body: { review_state: 'none' } })); await load();
		} catch (err) { error = errorText(codeOf(err)); }
	}
	// Full class names on purpose: Tailwind cannot see names built from parts.
	const look = {
		incomes: { estimated: 'border border-dashed border-incf bg-incf/15', planned: 'border border-dashed border-incf bg-incf/35', actual: 'bg-incf' },
		expenses: { estimated: 'border border-dashed border-expf bg-expf/15', planned: 'border border-dashed border-expf bg-expf/35', actual: 'bg-expf' }
	} as const;
	const segments = (flow: Flow, kind: 'incomes' | 'expenses') =>
		(['estimated', 'planned', 'actual'] as const)
			.map((key) => ({ key, value: key === 'estimated' && !estimates ? '0.00' : flow[key], style: look[kind][key] }))
			.filter((s) => units(s.value) > 0n);
</script>

{#snippet upcomingList()}
	<div class="flex items-center justify-between px-4 pb-1 pt-5"><h2 class="font-semibold">{t('planning.upcoming')}</h2>{#if pending}<span class="text-xs text-muted">{t(pending === 1 ? 'planning.pending_one' : 'planning.pending', { n: String(pending) })}</span>{/if}</div>
	{#if !upcoming.length}<p class="px-4 py-2 text-sm text-muted">{t('planning.empty')}</p>{:else}
		{#each upcomingGroups as group (group.month)}
			<section><h3 class="px-4 pb-1.5 pt-4 text-sm text-muted">{monthName(group.month, true)}</h3>
				<ul class="mx-2 divide-y divide-line/60 overflow-hidden rounded-xl border border-line/60 bg-surface">
					{#each group.items as item (`${item.entry_id ?? item.rule_id}-${item.date}`)}
						<li class="flex items-center gap-3 px-4 py-3" data-state={item.state}>
							{#snippet label()}<span class="flex flex-wrap items-center gap-x-1.5 gap-y-1"><span class="text-[15px] font-semibold">{item.name}</span>{#if item.installment || item.freq}<span class="inline-flex shrink-0 items-center gap-1 whitespace-nowrap rounded-full bg-budf/15 px-2 py-0.5 text-xs font-medium text-bud"><CalendarClock class="size-3.5" aria-hidden="true" />{item.installment ? t('inst.chip', { no: String(item.installment.no), n: String(item.installment.n) }) : t(item.freq === 'weekly' ? 'entry.repeat_weekly' : item.freq === 'yearly' ? 'entry.repeat_yearly' : 'entry.repeat_monthly')}</span>{/if}{#if item.variable}<span class="rounded-full bg-surface2 px-2 py-0.5 text-xs text-muted">{t('lists.variable')}</span>{/if}</span><span class="flex items-baseline gap-2 text-xs text-muted">{#if item.description}<span class="min-w-0 flex-1 truncate text-sm">{item.description}</span>{/if}<span class="num shrink-0">{dateLabel(item.date, i18n.lang)}{#if item.state === 'to_confirm'} · {t('planning.to_confirm')}{/if}</span></span>{/snippet}
							{#if item.entry_id}<button type="button" class="min-h-11 min-w-0 flex-1 text-left" onclick={() => open(item.entry_id!, item.date)}>{@render label()}</button>{:else}<span class="min-w-0 flex-1">{@render label()}</span>{/if}
							<span class="flex shrink-0 flex-col items-end gap-1.5"><span class="num font-semibold {item.kind === 'income' ? 'text-inc' : 'text-exp'}">{formatMoney(item.amount, item.currency, i18n.lang)}</span>
								{#if item.state === 'to_confirm' && item.entry_id}<button type="button" class="inline-flex min-h-11 items-center gap-1.5 rounded-lg border border-line px-3 text-sm font-semibold text-acct" aria-label={`${t('planning.confirm')} ${item.name}`} onclick={() => confirm(item.entry_id!)}><Check class="size-4" aria-hidden="true" />{t('planning.confirm')}</button>{/if}</span>
						</li>
					{/each}
				</ul>
			</section>
		{/each}
	{/if}
	<div class="h-16"></div>
{/snippet}

<Shell title={t('nav.planning')} period monthNav={false} right={desktop.current ? upcomingRight : undefined}>
	<div class="max-w-4xl p-4 lg:p-8">
		<Tabs label={t('planning.tabs')} items={[['balance', t('planning.balance')], ['expenses', t('planning.expenses')], ['incomes', t('planning.incomes')]]} selected={tab} onselect={(k) => (tab = k)} />
		{#if error}<p role="alert" class="mt-4 text-exp">{error}</p>{/if}
		{#if loading && !data}<Loader size="lg" label={t('common.loading')} />{:else if data}
			{@const here = row(current)}
			{@const next = row(nextMonth)}
			<dl class="mt-5 grid grid-cols-3 gap-3">
				{#each [[t('planning.end_balance', { month: monthName(current) }), here?.balance, ''], [t('planning.month_incomes', { month: monthName(nextMonth) }), next && dec(total(next.incomes)), 'text-inc'], [t('planning.month_expenses', { month: monthName(nextMonth) }), next && dec(total(next.expenses)), 'text-exp']] as [label, value, color] (label)}
					<div class="rounded-xl border border-line bg-surface p-3"><dt class="text-xs text-muted">{label}</dt><dd class="num mt-0.5 whitespace-nowrap text-[15px] font-semibold sm:text-lg {color}">{value ? money(value) : '–'}</dd></div>
				{/each}
			</dl>
			<div class="mb-2 mt-5 flex flex-wrap items-center justify-between gap-2">
				<div role="group" aria-label={t('planning.range')} class="inline-flex rounded-lg border border-line p-0.5 text-sm">
					{#each [[false, t('planning.real_projection')], [true, t('planning.future_only')]] as [future, label] (label)}
						<button type="button" aria-pressed={futureOnly === future} class="min-h-11 rounded-md px-3 font-semibold {futureOnly === future ? 'bg-surface2 text-ink' : 'text-muted'}" onclick={() => range(future as boolean)}>{label}</button>
					{/each}
				</div>
				<label class="flex min-h-11 items-center gap-2 text-sm"><input type="checkbox" role="switch" bind:checked={estimates} />{t('planning.estimates')}</label>
			</div>
			<div class="mb-2 flex items-center gap-2">
				<button type="button" class="grid size-11 place-items-center rounded-lg border border-line disabled:opacity-40" aria-label={t('planning.previous')} disabled={shift === 0} onclick={() => (shift -= 1)}><ChevronLeft class="size-5" aria-hidden="true" /></button>
				<h2 class="flex-1 text-center font-semibold" data-testid="planning-range">{monthName(months[0].month)} – {monthName(months[months.length - 1].month)}</h2>
				<button type="button" class="grid size-11 place-items-center rounded-lg border border-line disabled:opacity-40" aria-label={t('planning.next')} disabled={shift >= maxShift} onclick={() => (shift += 1)}><ChevronRight class="size-5" aria-hidden="true" /></button>
			</div>
			<div aria-label={t('planning.chart')} class="rounded-xl border border-line bg-surface p-3 pt-4" role="tabpanel" id="panel-{tab}" aria-labelledby="tab-{tab}">
				<div class="relative">
					<div class="flex h-48 gap-1" data-testid="planning-chart">
						{#each months as month (month.month)}
							<div class="relative flex min-w-0 flex-1 items-end justify-center gap-1" data-month={month.month} aria-label={`${monthName(month.month)}: ${money(month.balance)}`}>
								{#if month.month === current}<span class="absolute inset-y-0 left-1/2 w-px bg-ink/50" data-testid="planning-today" aria-hidden="true"></span>{/if}
								{#each shownKinds as kind (kind)}
									<div class="flex h-full w-[38%] max-w-5 flex-col justify-end" data-kind={kind}>
										{#each segments(month[kind], kind) as seg, i (seg.key)}<span class="block w-full {i === 0 ? 'rounded-t' : ''} {seg.style}" data-series={seg.key} style:height={`${pct(seg.value)}%`}></span>{/each}
									</div>
								{/each}
							</div>
						{/each}
					</div>
					{#if tab === 'balance'}
						<svg class="pointer-events-none absolute inset-0 h-48 w-full" viewBox="0 0 100 100" preserveAspectRatio="none" aria-hidden="true"><polyline data-testid="balance-line" {points} fill="none" stroke="var(--acc-t)" stroke-width="2.5" vector-effect="non-scaling-stroke" stroke-linejoin="round" /></svg>
						{#each balances as value, i (months[i].month)}<span class="absolute size-2 -translate-x-1/2 -translate-y-1/2 rounded-full bg-acct" data-testid="balance-point" style:left={`${xOf(i)}%`} style:top={`${yOf(value)}%`}></span>{/each}
					{/if}
				</div>
				<div class="mt-1 flex gap-1">{#each months as month (month.month)}<span class="min-w-0 flex-1 text-center text-xs {month.month === current ? 'font-bold text-ink' : 'text-muted'}">{monthName(month.month).slice(0, 3)}</span>{/each}</div>
				<div class="mt-3 flex flex-wrap gap-x-4 gap-y-1 text-xs text-muted">
					<span class="inline-flex items-center gap-1.5"><span class="size-2.5 rounded-sm bg-incf"></span>{t('planning.incomes')}</span>
					<span class="inline-flex items-center gap-1.5"><span class="size-2.5 rounded-sm bg-expf"></span>{t('planning.expenses')}</span>
					<span class="inline-flex items-center gap-1.5"><span class="h-0.5 w-4 bg-acct"></span>{t('planning.balance')}</span>
					<span class="inline-flex items-center gap-1.5"><span class="size-2.5 rounded-sm border border-dashed border-ink/60"></span>{t('planning.planned')} / {t('planning.estimated')}</span>
					<span class="inline-flex items-center gap-1.5"><span class="h-3 w-px bg-ink/60"></span>{t('planning.today', { date: dateLabel(data.today, i18n.lang) })}</span>
				</div>
			</div>
			<p class="mt-2 text-xs text-muted">{t('planning.note')}</p>
			{#if !desktop.current}<div class="-mx-2 mt-2">{@render upcomingList()}</div>{/if}
		{/if}
	</div>
</Shell>

{#if selected}<EntryForm kind={selected.kind === 'income' ? 'income' : 'expense'} entry={selected} onclose={() => (selected = null)} onsaved={load} />{/if}

{#snippet upcomingRight()}{@render upcomingList()}{/snippet}
