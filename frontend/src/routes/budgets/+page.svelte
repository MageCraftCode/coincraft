<script lang="ts">
	import { untrack } from 'svelte';
	import Busy from '#lib/ui/Busy.svelte';
	import Loader from '#lib/ui/Loader.svelte';
	import { Calendar, CalendarCheck, CalendarClock, CalendarDays, Check, ChevronDown, ChevronLeft, ChevronRight, ChevronUp, CircleAlert, Info, Lock, Pencil, PiggyBank, Plus, Repeat, RotateCcw, Trash2, TriangleAlert, Users, X } from '@lucide/svelte';
	import { client, codeOf, ok, type Schemas } from '#lib/api.ts';
	import { errorText, i18n, t, type Key } from '#lib/i18n.svelte.ts';
	import { formatMoney } from '#lib/money.ts';
	import { fallbackColors } from '#lib/palette.ts';
	import { dateLabel, localInputNow } from '#lib/date.ts';
	import { labelOf, periodBounds } from '#lib/periodMath.ts';
	import { row as fieldRow } from '#lib/ui/formStyles.ts';
	import { me } from '#lib/me.svelte.ts';
	import { bounds, currentLabel, datesBetween, period, plannedQuery, rangeLabel, setMonth, spanText } from '#lib/period.svelte.ts';
	import DailyBars from '#lib/ui/DailyBars.svelte';
	import EntryRow from '#lib/ui/EntryRow.svelte';
	import Shell from '#lib/ui/Shell.svelte';

	const PAGE = 10;
	let budgets = $state<Schemas['BudgetOut'][]>([]);
	let total = $state<Schemas['BudgetTotalOut'] | null>(null);
	let categories = $state<Schemas['CategoryOut'][]>([]);
	let accounts = $state<Schemas['AccountOut'][]>([]);
	/** The budget in the edit form; null while creating one. */
	let selected = $state<Schemas['BudgetDetail'] | null>(null);
	let view = $state<'list' | 'form'>('list');
	let loading = $state(true), saving = $state(false), error = $state('');
	let currency = $state('CRC');
	let name = $state(''), categoryId = $state(''), limit = $state(''), carry = $state(true), override = $state(''), accountIds = $state<string[]>([]), allAccounts = $state(true);
	let hint = $state<Schemas['HintOut'] | null>(null);
	let shares = $state<Schemas['BudgetShareOut'][]>([]), shareEmail = $state(''), shareError = $state('');
	/** Expanded cards, and what each shows (expenses, daily chart, history), fetched on first opening. */
	let open = $state<Record<string, boolean>>({});
	let expenses = $state<Record<string, { rows?: Schemas['EntryOut'][]; hidden?: Schemas['HiddenOut'] | null; detail?: Schemas['BudgetDetail']; failed?: boolean; all?: boolean }>>({});
	let latest = 0, latestHint = 0, shownMonth = '', shownPlanned = period.includePlanned, today = $state('');

	type Kind = Schemas['PeriodKind'];
	const MAX_MONTHS = 24;
	let periodKind = $state<Kind>('every'), rangeFrom = $state(''), rangeTo = $state(''), chosen = $state<string[]>([]), gridYear = $state(new Date().getFullYear());
	let fieldError = $state<{ range?: string; months?: string }>({});
	let showOutside = $state(false);

	const month = $derived(period.month ?? '');
	const activeBudgets = $derived(budgets.filter((budget) => budget.state === 'active'));
	const outside = $derived(budgets.filter((budget) => budget.state !== 'active'));
	const head = $derived(activeBudgets.find((budget) => budget.period_kind !== 'range'));
	const pad = (n: number) => String(n).padStart(2, '0');
	const dmy = (iso: string) => `${iso.slice(8, 10)}/${iso.slice(5, 7)}/${iso.slice(2, 4)}`;
	const addDay = (iso: string, n = 1) => new Date(Date.parse(`${iso}T00:00:00Z`) + n * 864e5).toISOString().slice(0, 10);
	const locale = () => (i18n.lang === 'es' ? 'es-CR' : 'en-US');
	const monthName = (label: string, style: 'long' | 'short' = 'long') => new Intl.DateTimeFormat(locale(), { month: style, timeZone: 'UTC' }).format(new Date(`${label}-01T00:00:00Z`));
	/** "Ene, Abr 2026 · Feb 2027": the chosen months grouped by year. */
	function monthsText(labels: string[]) {
		const years = [...new Set(labels.map((label) => label.slice(0, 4)))];
		return years.map((year) => `${labels.filter((label) => label.startsWith(year)).map((label) => monthName(label, 'short')).join(', ')} ${year}`).join(' · ');
	}
	const periodText = (budget: { period_kind: Kind; range_from?: string | null; range_to?: string | null; months: string[] }) => budget.period_kind === 'range' ? `${dmy(budget.range_from ?? '')} - ${dmy(budget.range_to ?? '')}` : budget.period_kind === 'months' ? monthsText(budget.months) : t('budgets.pill_every');
	/** Financial months a range touches, first to last. */
	function touched(from: string, to: string) {
		const labels: string[] = [], last = labelOf(to, me.monthStartDay);
		for (let label = labelOf(from, me.monthStartDay); label <= last && labels.length < 130; label = new Date(Date.UTC(+label.slice(0, 4), +label.slice(5, 7), 1)).toISOString().slice(0, 7)) labels.push(label);
		return labels;
	}
	const crossing = $derived(rangeFrom && rangeTo && rangeFrom <= rangeTo ? touched(rangeFrom, rangeTo) : []);
	const list = (names: string[]) => new Intl.ListFormat(locale(), { style: 'long', type: 'conjunction' }).format(names);
	const monthYear = (label: string) => `${monthName(label)} ${label.slice(0, 4)}`;
	const crossText = (from: string, to: string) => { const labels = touched(from, to); return t('budgets.range_crosses', { months: list(labels.length > 4 ? [monthYear(labels[0]), monthYear(labels[labels.length - 1])] : labels.map((label) => monthName(label))), last: monthYear(labels[labels.length - 1]) }); };
	const rangeDays = $derived(rangeFrom && rangeTo && rangeFrom <= rangeTo ? Math.round((Date.parse(rangeTo) - Date.parse(rangeFrom)) / 864e5) + 1 : 0);
	/** The form's period differs from the stored one: saving restarts the budget's limit history. */
	const periodChanged = $derived(!!selected && (periodKind !== selected.period_kind || (periodKind === 'range' && (rangeFrom !== selected.range_from || rangeTo !== selected.range_to)) || (periodKind === 'months' && chosen.join() !== selected.months.join())));
	const limitKey = $derived(periodKind === 'range' ? 'budgets.limit_range' : periodKind === 'months' ? 'budgets.limit_months' : 'budgets.limit');
	/** Does another budget of mine on the same category cover any of the days this one would? */
	const overlapping = $derived.by(() => {
		if (!categoryId) return undefined;
		const spans = (kind: Kind, from: string | null | undefined, to: string | null | undefined, months: string[]): [string, string][] => kind === 'every' ? [['0000-00-00', '9999-99-99']] : kind === 'range' ? (from && to ? [[from, addDay(to)]] : []) : months.map((label) => { const b = periodBounds(label, me.monthStartDay); return [b.from, b.to] as [string, string]; });
		const mine = spans(periodKind, rangeFrom, rangeTo, chosen);
		return budgets.find((other) => !other.shared && other.id !== selected?.id && other.category.id === categoryId && spans(other.period_kind, other.range_from, other.range_to, other.months).some(([a, b]) => mine.some(([c, d]) => a < d && c < b)));
	});
	const monthCaption = $derived.by(() => {
		if (me.monthStartDay === 1) return t('budgets.months_day1');
		const b = periodBounds(`${gridYear}-01`, me.monthStartDay);
		return t('budgets.months_dayn', { day: String(me.monthStartDay), example: `${monthName(`${gridYear}-01`, 'short')} ${gridYear}`, from: dmy(b.from), to: dmy(addDay(b.to, -1)) });
	});
	function toggleMonth(label: string) {
		fieldError.months = undefined;
		if (chosen.includes(label)) chosen = chosen.filter((value) => value !== label);
		else if (chosen.length >= MAX_MONTHS) fieldError.months = errorText('too_many_months');
		else chosen = [...chosen, label].sort();
	}
	function pickKind(kind: Kind) {
		periodKind = kind; fieldError = {};
		if (kind === 'range' && !rangeFrom) rangeFrom = rangeTo = today;
	}
	const money = (amount: string, cur = currency) => formatMoney(amount, cur, i18n.lang);
	const isZero = (amount: string) => /^0(?:\.0+)?$/.test(amount);
	const leftLabel = (b: { left: string }, cur = currency) => t(b.left.startsWith('-') ? 'budgets.over' : 'budgets.remaining', { amount: money(b.left.replace('-', ''), cur) });
	const tone = (status: Schemas['Status']) => status === 'over' ? 'bg-expf' : status === 'warn' ? 'bg-amber-700 dark:bg-amber-400' : 'bg-budf';
	const textTone = (status: Schemas['Status']) => status === 'over' ? 'text-exp' : status === 'warn' ? 'text-warn' : 'text-bud';
	const historyMonth = (value: string) => new Intl.DateTimeFormat(i18n.lang === 'es' ? 'es-CR' : 'en-US', { month: 'long', year: 'numeric', timeZone: 'UTC' }).format(new Date(`${value}-01T00:00:00Z`));
	// The period's own days (backend `from`/`to`, `to` exclusive), so a month from the 15th wraps the month end.
	function dailyDays(from: string, to: string, spent: Schemas['BudgetDetail']['days']) {
		const values = new Map(spent.map((day) => [day.date, day.spent]));
		return datesBetween(from, to).map((date) => ({ date, expenses: values.get(date) ?? '0.00', incomes: '0.00' }));
	}
	const span = (item: { from: string; to: string }) => spanText(item.from, item.to, i18n.lang);
	const stripe = 'background:repeating-linear-gradient(45deg,var(--exp-f) 0 4px,color-mix(in srgb,var(--exp-f) 50%,#000) 4px 8px)';

	async function load(keepOpen = false) {
		if (!month) return;
		const mine = ++latest;
		loading = true;
		if (!keepOpen) open = {};
		expenses = {};
		try {
			const query = { month, ...plannedQuery() };
			const [items, sum, cats, listedAccounts, profile] = await Promise.all([ok(client.GET('/budgets', { params: { query } })), ok(client.GET('/budgets/total', { params: { query } })), ok(client.GET('/categories', { params: { query: { kind: 'expense' } } })), ok(client.GET('/accounts')), ok(client.GET('/me'))]);
			if (mine !== latest) return;
			budgets = items; total = sum; categories = cats; accounts = listedAccounts.filter((account) => !account.archived); currency = profile.main_currency; today = localInputNow(profile.timezone).slice(0, 10); error = '';
			for (const budget of items) if (open[budget.id]) void loadExpenses(budget.id);
		} catch (err) {
			if (mine !== latest) return;
			error = errorText(codeOf(err));
			// cards kept open across a reload offer a retry instead of a skeleton that never ends
			for (const id in open) if (open[id]) expenses[id] = { failed: true };
		}
		finally { if (mine === latest) loading = false; }
	}
	async function loadExpenses(id: string) {
		const mine = latest;
		expenses[id] = {};
		try {
			const params = { path: { id }, query: { month, ...plannedQuery() } };
			const [list, detail] = await Promise.all([ok(client.GET('/budgets/{id}/expenses', { params })), ok(client.GET('/budgets/{id}', { params }))]);
			if (mine === latest) expenses[id] = { rows: list.items, hidden: list.hidden, detail };
		} catch { if (mine === latest) expenses[id] = { failed: true }; }
	}
	function toggle(id: string) {
		open[id] = !open[id];
		if (open[id] && (!expenses[id] || expenses[id].failed)) void loadExpenses(id);
	}
	function fill(budget: Schemas['BudgetDetail'] | null) {
		periodKind = budget?.period_kind ?? 'every'; rangeFrom = budget?.range_from ?? ''; rangeTo = budget?.range_to ?? ''; chosen = [...(budget?.months ?? [])]; gridYear = +(chosen[0] ?? month ?? today).slice(0, 4) || new Date().getFullYear(); fieldError = {};
		selected = budget; name = budget?.name ?? ''; categoryId = budget?.category.id ?? ''; limit = budget?.limit ?? ''; carry = budget?.carry_on ?? false; override = budget?.carry ?? ''; accountIds = budget?.account_ids ?? []; allAccounts = !accountIds.length; hint = null; shares = []; shareEmail = ''; shareError = ''; view = 'form'; if (budget) void loadShares(budget.id); if (categoryId) void loadHint(categoryId);
	}
	async function edit(id: string) {
		if (saving) return; saving = true;
		const mine = latest;
		try { const data = await ok(client.GET('/budgets/{id}', { params: { path: { id }, query: { month, ...plannedQuery() } } })); if (mine === latest) { error = ''; fill(data); } }
		catch (err) { error = errorText(codeOf(err)); } finally { saving = false; }
	}
	async function loadShares(id: string) {
		try { shares = await ok(client.GET('/budgets/{id}/shares', { params: { path: { id } } })); } catch (err) { error = errorText(codeOf(err)); }
	}
	async function addShare(event: SubmitEvent) {
		event.preventDefault(); if (!selected || !shareEmail.trim()) return; shareError = '';
		try { await ok(client.PUT('/budgets/{id}/shares', { params: { path: { id: selected.id } }, body: { email: shareEmail.trim() } })); shareEmail = ''; await loadShares(selected.id); }
		catch (err) { shareError = errorText(codeOf(err)); }
	}
	async function leave(budget: Schemas['BudgetOut']) {
		if (!me.id || !confirm(t('budgets.leave_confirm'))) return;
		try { await ok(client.DELETE('/budgets/{id}/shares/{user_id}', { params: { path: { id: budget.id, user_id: me.id } } })); await load(); }
		catch (err) { error = errorText(codeOf(err)); }
	}
	async function removeShare(share: Schemas['BudgetShareOut']) {
		if (!selected) return; shareError = '';
		try { await ok(client.DELETE('/budgets/{id}/shares/{user_id}', { params: { path: { id: selected.id, user_id: share.user_id } } })); shares = shares.filter((row) => row.user_id !== share.user_id); }
		catch (err) { shareError = errorText(codeOf(err)); }
	}
	async function loadHint(category: string) {
		const mine = ++latestHint; hint = null;
		try { const data = await ok(client.GET('/budgets/hint', { params: { query: { category } } })); if (mine === latestHint) hint = data; }
		catch { if (mine === latestHint) hint = null; }
	}
	async function save(event: SubmitEvent) {
		event.preventDefault(); if (!categoryId || saving || (periodChanged && !confirm(t('budgets.period_change_confirm')))) return; saving = true; fieldError = {}; error = '';
		try { const body = { name: name.trim(), category_id: categoryId, limit, carry: periodKind !== 'range' && carry, account_ids: allAccounts ? null : accountIds, period_kind: periodKind, ...(periodKind === 'range' ? { range_from: rangeFrom, range_to: rangeTo } : {}), ...(periodKind === 'months' ? { months: chosen } : {}) }; if (selected) await ok(client.PATCH('/budgets/{id}', { params: { path: { id: selected.id } }, body })); else await ok(client.POST('/budgets', { body })); view = 'list'; await load(); }
		catch (err) {
			const code = codeOf(err);
			if (code === 'range_end_before_start' || (periodKind === 'range' && code === 'invalid_date')) fieldError.range = errorText(code);
			else if (code === 'months_empty' || code === 'too_many_months') fieldError.months = errorText(code);
			else error = errorText(code);
		} finally { saving = false; }
	}
	async function saveOverride(clear = false) {
		if (!selected || saving) return; saving = true;
		try { await ok(client.PUT('/budgets/{id}/carry', { params: { path: { id: selected.id }, query: { month } }, body: { amount: clear ? null : override } })); view = 'list'; await load(); }
		catch (err) { error = errorText(codeOf(err)); } finally { saving = false; }
	}
	async function remove() {
		if (!selected || saving || !confirm(t('budgets.delete_confirm'))) return;
		saving = true;
		try { await ok(client.DELETE('/budgets/{id}', { params: { path: { id: selected.id } } })); view = 'list'; await load(); }
		catch (err) { error = errorText(codeOf(err)); } finally { saving = false; }
	}
	$effect(() => {
		const includePlanned = period.includePlanned;
		if (!month && me.email) setMonth(currentLabel(me.timezone, me.monthStartDay));
		if (month && month !== shownMonth) {
			shownMonth = month;
			view = 'list';
			void untrack(() => load());
		} else if (month && includePlanned !== shownPlanned) void untrack(() => load(true));
		shownPlanned = includePlanned;
	});
</script>

<Shell title={t('nav.budgets')} period>
	<div class="mx-auto max-w-4xl p-4 pb-24 lg:p-8">
		{#if error}<p role="alert" class="mb-4 text-exp">{error}</p>{/if}
		{#if view === 'list'}
			<div class="mb-4 flex items-center justify-between gap-3"><h2 class="text-lg font-semibold">{t('nav.budgets')}</h2><button type="button" disabled={!month || loading} class="inline-flex min-h-11 items-center gap-2 rounded-lg bg-acc px-4 text-sm font-semibold text-white disabled:opacity-50" onclick={() => fill(null)}><Plus class="size-4" aria-hidden="true" />{t('budgets.new')}</button></div>
			{#if month}<p class="-mt-2 mb-4 text-sm text-muted" data-testid="budgets-period"><span class="font-semibold text-ink">{rangeLabel(i18n.lang)}</span> · {head ? span(head) : spanText(bounds().from, bounds().to, i18n.lang)}</p>{/if}
			{#if loading}<Loader size="lg" label={t('common.loading')} />{:else if !budgets.length}<p class="rounded-xl border border-line/60 bg-surface p-4 text-muted">{t('budgets.empty')}</p>{:else}
				{#if total}{@render totalCard(total)}{/if}
				<ul class="space-y-3">{#each activeBudgets as budget (budget.id)}<li>{@render card(budget)}</li>{/each}</ul>
				{#if outside.length}
					{@const ended = outside.filter((b) => b.state === 'ended').length}
					{@const upcoming = outside.filter((b) => b.state === 'upcoming').length}
					{@const between = outside.filter((b) => b.state === 'between').length}
					<section class="mt-6" aria-labelledby="budgets-outside">
						<button type="button" aria-expanded={showOutside} aria-controls="budgets-outside-list" class="flex min-h-11 w-full items-center justify-between gap-3 text-left" onclick={() => (showOutside = !showOutside)}><span><span id="budgets-outside" class="block font-semibold">{t('budgets.outside', { n: String(outside.length) })}</span><span class="block text-sm text-muted">{t('budgets.outside_summary', { ended: String(ended), upcoming: String(upcoming), between: String(between) })}</span></span>{#if showOutside}<ChevronUp class="size-4 text-muted" aria-hidden="true" />{:else}<ChevronDown class="size-4 text-muted" aria-hidden="true" />{/if}</button>
						<ul id="budgets-outside-list" class="mt-3 space-y-3" hidden={!showOutside}>{#each outside as budget (budget.id)}<li>{@render card(budget)}</li>{/each}</ul>
					</section>
				{/if}
			{/if}
		{:else}
			<form class="mx-auto max-w-xl space-y-5 rounded-xl border border-line/60 bg-surface p-4 lg:p-6" onsubmit={save}>
				<div class="flex items-center justify-between gap-3"><h2 class="text-xl font-semibold">{t(selected ? 'budgets.edit' : 'budgets.new')}</h2><button type="button" class="grid size-11 place-items-center rounded-lg" aria-label={t('budgets.cancel')} onclick={() => (view = 'list')}><X class="size-5" aria-hidden="true" /></button></div>
				<label class="flex flex-col gap-1"><span>{t('budgets.name')}</span><input class="min-h-11 rounded-lg border border-line bg-surface2 px-3" maxlength="100" required bind:value={name} /></label>
				<label class="flex flex-col gap-1"><span>{t('budgets.category')}</span><select class="min-h-11 rounded-lg border border-line bg-surface2 px-3" required bind:value={categoryId} onchange={() => void loadHint(categoryId)}><option value="" disabled>{t('budgets.category')}</option>{#each categories.filter((c) => !c.archived) as category (category.id)}<option value={category.id}>{category.name}</option>{/each}</select></label>
				<fieldset class="space-y-2" aria-describedby={overlapping ? 'period-overlap' : undefined}>
					<legend class="mb-1">{t('budgets.period')}</legend>
					<div role="radiogroup" aria-label={t('budgets.period')} class="space-y-2">
						{#each [['every', Repeat, 'budgets.period_every', 'budgets.period_every_hint'], ['range', CalendarDays, 'budgets.period_range', 'budgets.period_range_hint'], ['months', Calendar, 'budgets.period_months', 'budgets.period_months_hint']] as const as [kind, Icon, title, hintKey] (kind)}
							<label class="flex min-h-11 cursor-pointer items-start gap-3 rounded-lg border-2 p-3 focus-within:outline focus-within:outline-2 focus-within:outline-offset-2 focus-within:outline-acct {periodKind === kind ? 'border-acc bg-surface2' : 'border-line/60'}"><input class="mt-0.5 size-5 accent-acct" type="radio" name="period-kind" value={kind} checked={periodKind === kind} onchange={() => pickKind(kind)} /><span><span class="flex items-center gap-2 font-medium"><Icon class="size-4" aria-hidden="true" />{t(title)}</span><span class="block text-sm text-muted">{t(hintKey)}</span></span></label>
						{/each}
					</div>
				</fieldset>
				{#if periodChanged}<p class="flex items-start gap-2 text-sm text-muted"><Info class="mt-0.5 size-4 shrink-0" aria-hidden="true" />{t('budgets.period_change_hint')}</p>{/if}
				{#if overlapping}<p id="period-overlap" class="flex items-start gap-2 rounded-lg border border-warn p-3 text-sm"><TriangleAlert class="mt-0.5 size-4 shrink-0 text-warn" aria-hidden="true" /><span>{t('budgets.overlap', { category: overlapping.category.name })}</span></p>{/if}
				{#if periodKind === 'range'}
					<fieldset class="space-y-3"><legend class="mb-1">{t('budgets.dates')}</legend>
						{#each [['from', 'budgets.from'], ['to', 'budgets.to']] as const as [which, key] (which)}
							<div class="flex flex-col gap-1"><span class="text-sm" aria-hidden="true">{t(key)}</span><label class="{fieldRow} num relative focus-within:outline focus-within:outline-2 focus-within:outline-acct"><Calendar class="size-5 text-muted" aria-hidden="true" /><span class="flex-1" aria-hidden="true">{dateLabel(which === 'from' ? rangeFrom : rangeTo, i18n.lang)}</span>{#if which === 'from'}<input type="date" required aria-label={t(key)} class="absolute inset-0 size-full cursor-pointer opacity-0" onclick={(event) => event.currentTarget.showPicker?.()} bind:value={rangeFrom} />{:else}<input type="date" required aria-label={t(key)} aria-invalid={!!fieldError.range} aria-describedby={fieldError.range ? 'range-error' : undefined} class="absolute inset-0 size-full cursor-pointer opacity-0" onclick={(event) => event.currentTarget.showPicker?.()} bind:value={rangeTo} />{/if}</label></div>
						{/each}
						{#if fieldError.range}<p id="range-error" role="alert" class="flex items-center gap-2 text-sm text-exp"><CircleAlert class="size-4" aria-hidden="true" />{fieldError.range}</p>{/if}
						<p class="text-sm" aria-live="polite">{#if rangeDays}<span class="font-semibold">{t('budgets.range_summary', { days: String(rangeDays), from: dmy(rangeFrom), to: dmy(rangeTo) })}</span>{/if}</p>
						{#if crossing.length > 1}<p class="flex items-start gap-2 rounded-lg bg-surface2 p-3 text-sm"><Info class="mt-0.5 size-4 shrink-0 text-muted" aria-hidden="true" /><span>{crossText(rangeFrom, rangeTo)}</span></p>{/if}
						<p class="text-sm text-muted">{t('budgets.range_dates_note')}</p>
					</fieldset>
				{:else if periodKind === 'months'}
					<div role="group" aria-labelledby="months-label" class="space-y-3">
						<span id="months-label">{t('budgets.months')}</span>
						<div class="flex items-center justify-between gap-3"><button type="button" class="grid size-11 place-items-center rounded-lg border border-line" aria-label={t('budgets.year_prev')} onclick={() => gridYear--}><ChevronLeft class="size-5" aria-hidden="true" /></button><span class="num font-semibold" aria-live="polite">{gridYear}</span><button type="button" class="grid size-11 place-items-center rounded-lg border border-line" aria-label={t('budgets.year_next')} onclick={() => gridYear++}><ChevronRight class="size-5" aria-hidden="true" /></button></div>
						<div class="grid grid-cols-3 gap-2 lg:grid-cols-4">
							{#each Array.from({ length: 12 }, (_, i) => `${gridYear}-${pad(i + 1)}`) as label (label)}
								{@const on = chosen.includes(label)}
								<button type="button" role="checkbox" aria-checked={on} aria-label="{monthName(label)} {gridYear}" aria-describedby={fieldError.months ? 'months-error' : undefined} class="inline-flex min-h-11 items-center justify-center gap-1.5 rounded-lg border-2 text-sm focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-acct {on ? 'border-acc bg-acc font-bold text-white' : 'border-line/60'}" onclick={() => toggleMonth(label)}>{#if on}<Check class="size-4" aria-hidden="true" />{/if}{monthName(label, 'short')}</button>
							{/each}
						</div>
						<p class="text-sm" aria-live="polite"><span class="font-semibold">{t(chosen.length === 1 ? 'budgets.months_chosen_one' : 'budgets.months_chosen', { n: String(chosen.length) })}</span> <span class="text-muted">{t('budgets.months_max', { max: String(MAX_MONTHS) })}</span>{#if chosen.length}<span class="block text-muted">{monthsText(chosen)}</span>{/if}</p>
						{#if chosen.length}<button type="button" class="inline-flex min-h-11 items-center rounded-lg px-3 text-sm font-semibold text-acct" onclick={() => (chosen = [])}>{t('budgets.months_clear')}</button>{/if}
						{#if fieldError.months}<p id="months-error" role="alert" class="flex items-center gap-2 text-sm text-exp"><CircleAlert class="size-4" aria-hidden="true" />{fieldError.months}</p>{/if}
						<p class="text-sm text-muted">{t('budgets.months_year_hint')} {monthCaption}</p>
					</div>
				{/if}
				<label class="flex flex-col gap-1"><span>{t(limitKey)}</span><input class="min-h-11 rounded-lg border border-line bg-surface2 px-3 num" inputmode="decimal" required bind:value={limit} /></label>
				{#if periodKind !== 'every'}<p class="text-sm text-muted">{t(periodKind === 'range' ? 'budgets.limit_range_hint' : 'budgets.limit_months_hint')}</p>{/if}
				{#if hint}{#if hint.months === 0 || (isZero(hint.median) && isZero(hint.mean))}<p class="text-sm text-muted">{t('budgets.no_history')}</p>{:else}<p class="text-sm text-muted">{t('budgets.hint', { median: money(hint.median), mean: money(hint.mean) })}</p>{/if}{/if}
				<fieldset class="space-y-2"><legend>{t('budgets.accounts')}</legend><label class="flex min-h-11 items-center gap-3"><input class="size-5 accent-acct" type="checkbox" checked={allAccounts} onchange={(event) => { allAccounts = event.currentTarget.checked; if (allAccounts) accountIds = []; }} /><span>{t('panel.all_accounts')}</span></label>{#if !allAccounts}<div class="space-y-2 pl-7">{#each accounts as account (account.id)}<label class="flex min-h-11 items-center gap-3"><input class="size-5 accent-acct" type="checkbox" value={account.id} bind:group={accountIds} /><span>{account.name}</span></label>{/each}</div>{/if}</fieldset>
				{#if periodKind === 'range'}
					<p class="flex items-start gap-2 text-sm text-muted"><Info class="mt-0.5 size-4 shrink-0" aria-hidden="true" />{t('budgets.range_no_carry')}</p>
				{:else}
					<label class="flex min-h-11 cursor-pointer items-start gap-3 py-2"><input class="mt-0.5 size-5 accent-acct" type="checkbox" aria-label={t(periodKind === 'months' ? 'budgets.carry_months' : 'budgets.carry')} bind:checked={carry} /><span><span class="block font-medium">{t(periodKind === 'months' ? 'budgets.carry_months' : 'budgets.carry')}</span><span class="block text-sm text-muted">{t(periodKind === 'months' ? 'budgets.carry_months_hint' : 'budgets.carry_hint')}</span></span></label>
				{/if}
				{#if selected?.carry_on && periodKind !== 'range'}
					<div class="border-t border-line/60 pt-4">
						<h3 class="font-semibold">{t('budgets.carry_from')}</h3><p class="num mt-1 text-sm text-muted">{money(selected.carry)}</p>
						<label class="mt-3 flex flex-col gap-1"><span class="text-sm">{t('budgets.override_carry')}</span><input class="min-h-11 rounded-lg border border-line bg-surface2 px-3 num" inputmode="decimal" bind:value={override} /></label>
						<div class="mt-3 flex flex-wrap gap-2"><button type="button" class="min-h-11 rounded-lg border border-line px-4 text-sm font-semibold" disabled={saving} onclick={() => void saveOverride()}>{t('budgets.save_override')}</button><button type="button" class="min-h-11 rounded-lg px-4 text-sm font-semibold" disabled={saving} onclick={() => void saveOverride(true)}>{t('budgets.clear_override')}</button></div>
					</div>
				{/if}
				<div class="flex flex-wrap gap-3"><button class="min-h-11 rounded-lg bg-acc px-4 text-sm font-semibold text-white disabled:opacity-50" disabled={saving} aria-busy={saving}><Busy busy={saving} label={t('common.saving')}>{t('common.save')}</Busy></button><button type="button" class="min-h-11 rounded-lg px-4 text-sm font-semibold" onclick={() => (view = 'list')}>{t('common.cancel')}</button>{#if selected}<button type="button" class="ml-auto inline-flex min-h-11 items-center gap-2 rounded-lg px-4 text-sm font-semibold text-exp" disabled={saving} onclick={() => void remove()}><Trash2 class="size-4" aria-hidden="true" />{t('common.delete')}</button>{/if}</div>
			</form>
			{#if selected}
				<section class="mx-auto mt-4 max-w-xl space-y-3 rounded-xl border border-line/60 bg-surface p-4 lg:p-6" aria-labelledby="budget-share">
					<h2 id="budget-share" class="text-xl font-semibold">{t('budgets.share_title')}</h2>
					<p id="share-warning" class="flex items-start gap-2 rounded-lg border border-warn p-3 text-sm"><TriangleAlert class="mt-0.5 size-4 shrink-0 text-warn" aria-hidden="true" /><span>{t('budgets.share_warning', { category: selected.category.name })}</span></p>
					<p class="text-sm text-muted">{t('budgets.share_readonly')}</p>
					<form class="space-y-3" onsubmit={addShare}>
						<label class="flex flex-col gap-1"><span>{t('sharing.email')}</span><input class="min-h-11 rounded-lg border border-line bg-surface2 px-3" type="email" aria-describedby="share-warning" aria-invalid={!!shareError} bind:value={shareEmail} /></label>
						{#if shareError}<p role="alert" class="text-sm text-exp">{shareError}</p>{/if}
						<button class="min-h-11 w-full rounded-lg bg-acc px-4 text-sm font-semibold text-white sm:w-auto">{t('sharing.add')}</button>
					</form>
					{#if shares.length}
						<ul>{#each shares as share (share.user_id)}<li class="flex items-center gap-2 border-t border-line/60 py-3"><span class="min-w-0 flex-1 break-all">{share.email}</span><button type="button" class="min-h-11 rounded-lg border border-exp px-3 text-exp" aria-label={t('sharing.remove_named', { email: share.email })} onclick={() => void removeShare(share)}>{t('sharing.remove')}</button></li>{/each}</ul>
					{:else}<p class="text-muted">{t('budgets.share_empty')}</p>{/if}
				</section>
			{/if}
		{/if}
	</div>
</Shell>

{#snippet totalCard(sum: Schemas['BudgetTotalOut'])}
	{@const over = sum.status === 'over'}
	{@const excess = sum.left.replace('-', '')}
	{@const within = isZero(sum.available) || sum.available.startsWith('-') ? 0 : 10000 / Math.max(sum.percent, 100)}
	<section aria-labelledby="budgets-total" class="mb-4 rounded-xl border border-line/60 bg-surface p-4 lg:p-6" data-testid="budgets-total">
		<div class="flex flex-wrap items-baseline justify-between gap-x-3"><h2 id="budgets-total" class="text-lg font-semibold">{t('budgets.total')}</h2><span class="num text-sm text-muted">{t(sum.budget_count === 1 ? 'budgets.total_count_one' : 'budgets.total_count', { n: String(sum.budget_count), currency })}</span></div>
		{#if sum.budget_count}
			<p class="mt-2 flex flex-wrap items-baseline gap-x-2"><span class="num text-2xl font-semibold lg:text-3xl">{money(sum.spent)}</span><span class="num text-sm text-muted">{t('budgets.total_of', { amount: money(sum.available) })}</span></p>
			<div class="mt-3 flex h-3.5 overflow-hidden rounded-full bg-surface2" role="progressbar" aria-valuenow={Math.min(sum.percent, 100)} aria-valuemin="0" aria-valuemax="100" aria-label={t(over ? 'budgets.total_bar_over' : 'budgets.total_bar', { percent: String(sum.percent) })}>
				<!-- over: the bar is all that was spent, the striped part what exceeds the available amount (percent > 100) -->
				{#if over}<div class="h-full bg-expf" style="width:{within}%"></div><div class="h-full min-w-1 flex-1" style={stripe}></div>{:else}<div class="h-full rounded-full {tone(sum.status)}" style="width:{Math.min(sum.percent, 100)}%"></div>{/if}
			</div>
			<div class="mt-1.5 flex flex-wrap justify-between gap-x-3 gap-y-1 text-sm"><span class="num text-muted">{sum.percent} %{over ? ` · ${t('budgets.total_over_count', { n: String(sum.over_count), total: String(sum.budget_count) })}` : ''}</span><span class="num inline-flex items-center gap-1 font-semibold {textTone(sum.status)}">{#if over}<CircleAlert class="size-4" aria-hidden="true" />{/if}{leftLabel(sum)}</span></div>
			{#if over}<p class="mt-2 flex flex-wrap items-center gap-x-4 gap-y-1 text-xs text-muted"><span class="inline-flex items-center gap-1.5"><span class="inline-block h-2.5 w-4 rounded-sm bg-expf"></span>{t('budgets.within')}</span><span class="inline-flex items-center gap-1.5"><span class="inline-block h-2.5 w-4 rounded-sm" style={stripe}></span>{t('budgets.excess', { amount: money(excess) })}</span></p>{/if}
			{#if sum.shared_count}<p class="mt-3 flex items-center gap-2 text-sm text-muted"><Users class="size-4" aria-hidden="true" />{t(sum.shared_count === 1 ? 'budgets.shared_count_one' : 'budgets.shared_count', { n: String(sum.shared_count) })}</p>{/if}
		{:else if budgets.length}
			<p class="mt-2 text-muted">{t('budgets.total_none')}</p>
		{/if}
		{#if sum.rates.length}
			<div class="mt-4 flex items-start gap-2.5 border-t border-line/60 pt-3 text-sm">
				<Info class="mt-0.5 size-4 shrink-0 text-muted" aria-hidden="true" />
				<div>
					<p>{t('budgets.rates')}</p>
					{#each sum.rates as r}<p class="num text-muted">{formatMoney('1', r.currency, i18n.lang, 0)} = {formatMoney(r.rate, 'CRC', i18n.lang)} · {t(`fx.source.${r.source}` as Key)} · {r.date}</p>{/each}
				</div>
			</div>
		{/if}
		{#if sum.deferred.length || sum.outside_count}
			<div class="mt-4 space-y-2 border-t border-line/60 pt-3 text-sm">
				{#each sum.deferred as item (item.name)}<p class="flex items-start gap-2.5"><Info class="mt-0.5 size-4 shrink-0 text-muted" aria-hidden="true" /><span>{t('budgets.total_excludes', { name: item.name, month: monthYear(item.month) })}</span></p>{/each}
				{#if sum.outside_count}<p class="flex items-start gap-2.5"><Info class="mt-0.5 size-4 shrink-0 text-muted" aria-hidden="true" /><span>{t(sum.outside_count === 1 ? 'budgets.total_outside_one' : 'budgets.total_outside', { n: String(sum.outside_count) })}</span></p>{/if}
			</div>
		{/if}
	</section>
{/snippet}

{#snippet card(budget: Schemas['BudgetOut'])}
	{@const state = expenses[budget.id]}
	{@const bm = (amount: string) => money(amount, budget.currency)}
	{@const category = categories.find((c) => c.id === budget.category.id)}
	{@const live = budget.state === 'active'}
	{@const crosses = budget.period_kind === 'range' && !!budget.range_from && !!budget.range_to && labelOf(budget.range_from, me.monthStartDay) !== labelOf(budget.range_to, me.monthStartDay)}
	<article class="rounded-xl border bg-surface p-4 {live ? 'border-line/60' : 'border-dashed border-line'}" aria-labelledby="budget-{budget.id}">
		<div class="flex gap-3">
			<span class="grid size-9 shrink-0 place-items-center rounded-full text-white" style="background:{fallbackColors[0]}"><PiggyBank class="size-4" aria-hidden="true" /></span>
			<div class="min-w-0 flex-1">
				<h3 id="budget-{budget.id}" class="font-semibold">{budget.name}</h3>
				{#if budget.shared}<p class="mt-0.5 inline-flex items-center gap-1 rounded-full bg-surface2 px-2 py-0.5 text-xs"><Users class="size-3" aria-hidden="true" />{t('budgets.shared_by', { name: budget.owner_name ?? t('budgets.another_user') })}</p><button type="button" class="mt-1 inline-flex min-h-11 items-center text-sm font-semibold text-exp underline" aria-label={t('budgets.leave_named', { name: budget.name })} onclick={() => void leave(budget)}>{t('budgets.leave')}</button>{/if}
				<p class="text-xs text-muted">{budget.category.name} · {#if budget.period_kind === 'every'}{t('budgets.meta_limit', { amount: bm(budget.limit) })} · {span(budget)}{:else}{t(budget.period_kind === 'range' ? 'budgets.meta_total' : 'budgets.meta_per_month', { amount: bm(budget.limit) })}{/if}</p>
					<p class="mt-1 flex flex-wrap gap-1.5 text-xs">
						<span class="inline-flex items-center gap-1 rounded-full bg-surface2 px-2 py-1">{#if budget.period_kind === 'every'}<Repeat class="size-3 shrink-0" aria-hidden="true" />{:else}<CalendarDays class="size-3 shrink-0" aria-hidden="true" />{/if}{periodText(budget)}</span>
						{#if budget.state === 'upcoming'}<span class="inline-flex items-center gap-1 rounded-full bg-surface2 px-2 py-1"><CalendarClock class="size-3 shrink-0" aria-hidden="true" />{t('budgets.starts', { date: dmy(budget.from) })}</span>
						{:else if budget.state === 'ended'}<span class="inline-flex items-center gap-1 rounded-full bg-surface2 px-2 py-1"><CalendarCheck class="size-3 shrink-0" aria-hidden="true" />{t('budgets.ended', { date: dmy(addDay(budget.to, -1)) })}</span>
						{:else if budget.state === 'between'}<span class="inline-flex items-center gap-1 rounded-full bg-surface2 px-2 py-1"><CalendarClock class="size-3 shrink-0" aria-hidden="true" />{t('budgets.back_in', { month: historyMonth((budget.state_date ?? '').slice(0, 7)) })}</span>{/if}
					</p>
				{#if !isZero(budget.carry)}<p class="mt-0.5 inline-flex items-center gap-1 text-xs text-muted"><RotateCcw class="size-3" aria-hidden="true" />{t('budgets.available', { available: bm(budget.available), limit: bm(budget.limit), carry: bm(budget.carry.replace('-', '')), sign: budget.carry.startsWith('-') ? '−' : '+' })}</p>{/if}
			</div>
			{#if !budget.shared}<button type="button" class="-mt-2 -mr-2 grid size-11 shrink-0 place-items-center rounded-lg text-muted hover:bg-surface2" aria-label={t('budgets.edit_named', { name: budget.name })} disabled={saving} onclick={() => void edit(budget.id)}><Pencil class="size-4" aria-hidden="true" /></button>{/if}
		</div>
		{#if !live && budget.state !== 'upcoming'}<p class="mt-3 text-sm text-muted">{budget.period_kind === 'range' ? t('budgets.final_range') : t('budgets.last_period', { month: historyMonth(budget.from.slice(0, 7)) })}</p>{/if}
		<div class="{live || budget.state === 'upcoming' ? 'mt-3' : 'mt-1.5'} h-2.5 overflow-hidden rounded-full bg-surface2" role="progressbar" aria-valuenow={Math.min(budget.percent, 100)} aria-valuetext="{budget.percent} %" aria-valuemin="0" aria-valuemax="100" aria-labelledby="budget-{budget.id}"><div class="h-full rounded-full {tone(budget.status)}" style="width:{Math.min(budget.percent, 100)}%"></div></div>
		{#if budget.state === 'upcoming'}
			<div class="mt-1.5 flex flex-wrap justify-between gap-x-3 gap-y-0.5 text-sm"><span class="num text-muted">{t('budgets.not_started')} · 0 %</span><span class="num font-semibold">{t('budgets.limit_amount', { amount: bm(budget.limit) })}</span></div>
		{:else}
		<div class="mt-1.5 flex flex-wrap justify-between gap-x-3 gap-y-0.5 text-sm"><span class="num whitespace-nowrap text-muted">{bm(budget.spent)} · {budget.percent} %</span><span class="num inline-flex items-center gap-1 font-semibold whitespace-nowrap {textTone(budget.status)}">{#if budget.status === 'over'}<CircleAlert class="size-4" aria-hidden="true" />{/if}{leftLabel(budget, budget.currency)}</span></div>
		{/if}
		{#if crosses && live}<p class="mt-2 flex items-start gap-2 text-xs text-muted"><Info class="mt-0.5 size-3.5 shrink-0" aria-hidden="true" />{crossText(budget.range_from ?? '', budget.range_to ?? '')}</p>{/if}
		{#if budget.state === 'upcoming'}<!-- nothing to expand before it starts -->
		{:else}
		{#if !budget.expense_count}
			<p class="mt-2 flex min-h-11 items-center gap-2 border-t border-line/60 pt-1 text-sm text-muted"><PiggyBank class="size-4" aria-hidden="true" />{t('budgets.no_expenses')}</p>
		{/if}
		<button type="button" aria-expanded={!!open[budget.id]} aria-controls="expenses-{budget.id}" class="-mx-1 mt-2 flex min-h-11 w-[calc(100%+0.5rem)] items-center justify-between gap-3 border-t border-line/60 px-1 text-left text-sm font-semibold hover:bg-surface2" onclick={() => toggle(budget.id)}><span>{!budget.expense_count ? t(open[budget.id] ? 'budgets.hide_history' : 'budgets.see_history') : open[budget.id] ? t('budgets.hide') : t(budget.expense_count === 1 ? 'budgets.see_one' : 'budgets.see', { n: String(budget.expense_count) })}</span>{#if open[budget.id]}<ChevronUp class="size-4 text-muted" aria-hidden="true" />{:else}<ChevronDown class="size-4 text-muted" aria-hidden="true" />{/if}</button>
		<div id="expenses-{budget.id}" hidden={!open[budget.id]}>
			{#if !open[budget.id]}<!-- closed: nothing rendered -->
			{:else if state?.failed}
				<div role="alert" class="-mx-4 flex flex-wrap items-center justify-between gap-3 border-t border-line/60 px-4 py-3"><span class="flex items-center gap-2 text-sm text-exp"><CircleAlert class="size-4" aria-hidden="true" />{t('budgets.expenses_failed')}</span><button type="button" class="inline-flex min-h-11 items-center rounded-lg border border-line px-4 text-sm font-semibold" onclick={() => void loadExpenses(budget.id)}>{t('common.retry')}</button></div>
			{:else if !state?.rows || !state.detail}
				<div role="status" class="-mx-4 border-t border-line/60 px-4 py-3"><span class="mb-3 block text-sm text-muted">{t('budgets.expenses_loading')}</span>{#each [0, 1, 2] as i (i)}<div class="mb-3 flex items-center gap-3 motion-safe:animate-pulse" aria-hidden="true"><span class="size-10 shrink-0 rounded-full bg-surface2"></span><span class="flex-1 space-y-2"><span class="block h-3 w-2/3 rounded bg-surface2"></span><span class="block h-3 w-1/3 rounded bg-surface2"></span></span><span class="h-4 w-16 rounded bg-surface2"></span></div>{/each}</div>
			{:else}
				{@const detail = state.detail}
				{@const rest = state.all ? 0 : state.rows.length - PAGE}
				{#if state.rows.length}<ul class="-mx-4 divide-y divide-line/60 border-t border-line/60">{#each state.all ? state.rows : state.rows.slice(0, PAGE) as entry (entry.id)}<li><EntryRow {entry} {category} href="/expenses?entry={entry.id}" /></li>{/each}</ul>{/if}
				{#if state.hidden}<p class="-mx-4 flex items-center gap-2 border-t border-line/60 px-4 py-3 text-sm text-muted"><Lock class="size-4 shrink-0" aria-hidden="true" />{t(state.hidden.count === 1 ? 'budgets.hidden_one' : 'budgets.hidden', { n: String(state.hidden.count), amount: money(state.hidden.amount, state.hidden.currency) })}</p>{/if}
				{#if rest > 0}<button type="button" class="mt-3 inline-flex min-h-11 items-center gap-2 rounded-lg border border-line px-4 text-sm font-semibold" onclick={() => (state.all = true)}><ChevronDown class="size-4" aria-hidden="true" />{t(rest === 1 ? 'budgets.rest_one' : 'budgets.rest', { n: String(rest) })}</button>{/if}
				<section class="mt-3 rounded-xl border border-line/60 bg-surface p-4"><h4 class="mb-3 font-semibold">{t('budgets.daily')}</h4><DailyBars days={dailyDays(detail.from, detail.to, detail.days)} {today} /></section>
				<section class="mt-3 rounded-xl border border-line/60 bg-surface p-4"><h4 class="mb-3 font-semibold">{t('budgets.history')}</h4><ul class="space-y-2">{#each detail.history as item (item.month)}<li class="flex justify-between gap-3 text-sm"><span>{historyMonth(item.month)}</span><span class="num text-muted">{bm(item.spent)} / {bm(item.available)}</span></li>{/each}{#if detail.period_kind === 'months'}{#each detail.months.filter((label) => label > month) as label (label)}<li class="flex justify-between gap-3 text-sm"><span>{historyMonth(label)}</span><span class="text-muted">{t('budgets.pending')}</span></li>{/each}{/if}</ul></section>
			{/if}
		</div>
		{/if}
	</article>
{/snippet}
