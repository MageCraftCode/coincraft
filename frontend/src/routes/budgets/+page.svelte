<script lang="ts">
	import { untrack } from 'svelte';
	import Busy from '#lib/ui/Busy.svelte';
	import Loader from '#lib/ui/Loader.svelte';
	import { Pencil, PiggyBank, Plus, RotateCcw, Trash2, X } from '@lucide/svelte';
	import { client, codeOf, ok, type Schemas } from '#lib/api.ts';
	import { errorText, i18n, t } from '#lib/i18n.svelte.ts';
	import { formatMoney } from '#lib/money.ts';
	import { fallbackColors } from '#lib/palette.ts';
	import { localInputNow } from '#lib/date.ts';
	import { me } from '#lib/me.svelte.ts';
	import { bounds, currentLabel, datesBetween, period, plannedQuery, rangeLabel, setMonth, spanText } from '#lib/period.svelte.ts';
	import DailyBars from '#lib/ui/DailyBars.svelte';
	import Shell from '#lib/ui/Shell.svelte';

	type View = 'list' | 'form' | 'detail';
	let budgets = $state<Schemas['BudgetOut'][]>([]);
	let categories = $state<Schemas['CategoryOut'][]>([]);
	let accounts = $state<Schemas['AccountOut'][]>([]);
	let detail = $state<Schemas['BudgetDetail'] | null>(null);
	let selected = $state<Schemas['BudgetOut'] | null>(null);
	let view = $state<View>('list');
	let loading = $state(true), saving = $state(false), error = $state('');
	let currency = $state('CRC');
	let name = $state(''), categoryId = $state(''), limit = $state(''), carry = $state(true), override = $state(''), accountIds = $state<string[]>([]), allAccounts = $state(true);
	let hint = $state<Schemas['HintOut'] | null>(null);
	let latest = 0, latestHint = 0, shownMonth = '', shownPlanned = period.includePlanned, today = $state('');

	const month = $derived(period.month ?? '');
	const money = (amount: string) => formatMoney(amount, currency, i18n.lang);
	const isZero = (amount: string) => /^0(?:\.0+)?$/.test(amount);
	const leftLabel = (budget: Schemas['BudgetOut']) => t(budget.left.startsWith('-') ? 'budgets.over' : 'budgets.remaining', { amount: money(budget.left.replace('-', '')) });
	const tone = (budget: Schemas['BudgetOut']) => budget.status === 'over' ? 'bg-expf' : budget.status === 'warn' ? 'bg-amber-700 dark:bg-amber-400' : 'bg-budf';
	const historyMonth = (value: string) => new Intl.DateTimeFormat(i18n.lang === 'es' ? 'es-CR' : 'en-US', { month: 'long', year: 'numeric', timeZone: 'UTC' }).format(new Date(`${value}-01T00:00:00Z`));
	// The period's own days (backend `from`/`to`, `to` exclusive), so a month from the 15th wraps the month end.
	function dailyDays(from: string, to: string, spent: Schemas['BudgetDetail']['days']) {
		const values = new Map(spent.map((day) => [day.date, day.spent]));
		return datesBetween(from, to).map((date) => ({ date, expenses: values.get(date) ?? '0.00', incomes: '0.00' }));
	}
	const span = (item: { from: string; to: string }) => spanText(item.from, item.to, i18n.lang);

	async function load() {
		if (!month) return;
		const mine = ++latest;
		loading = true;
		try {
			const [items, cats, listedAccounts, profile] = await Promise.all([ok(client.GET('/budgets', { params: { query: { month, ...plannedQuery() } } })), ok(client.GET('/categories', { params: { query: { kind: 'expense' } } })), ok(client.GET('/accounts')), ok(client.GET('/me'))]);
			if (mine !== latest) return;
			budgets = items; categories = cats.filter((category) => !category.archived); accounts = listedAccounts.filter((account) => !account.archived); currency = profile.main_currency; today = localInputNow(profile.timezone).slice(0, 10); error = '';
		} catch (err) { if (mine === latest) error = errorText(codeOf(err)); }
		finally { if (mine === latest) loading = false; }
	}
	async function showDetail(budget: Schemas['BudgetOut']) {
		selected = budget; view = 'detail'; const mine = ++latest; loading = true;
		try { const data = await ok(client.GET('/budgets/{id}', { params: { path: { id: budget.id }, query: { month, ...plannedQuery() } } })); if (mine !== latest) return; detail = data; override = data.carry; error = ''; }
		catch (err) { if (mine === latest) error = errorText(codeOf(err)); }
		finally { if (mine === latest) loading = false; }
	}
	function openForm(budget: Schemas['BudgetOut'] | null = null) {
		selected = budget; name = budget?.name ?? ''; categoryId = budget?.category.id ?? ''; limit = budget?.limit ?? ''; carry = budget ? (detail?.carry_on ?? false) : false; accountIds = budget ? (detail?.account_ids ?? []) : []; allAccounts = !accountIds.length; hint = null; view = 'form'; if (categoryId) void loadHint(categoryId);
	}
	async function loadHint(category: string) {
		const mine = ++latestHint; hint = null;
		try { const data = await ok(client.GET('/budgets/hint', { params: { query: { category } } })); if (mine === latestHint) hint = data; }
		catch { if (mine === latestHint) hint = null; }
	}
	async function save(event: SubmitEvent) {
		event.preventDefault(); if (!categoryId || saving) return; saving = true;
		try { const body = { name: name.trim(), category_id: categoryId, limit, carry, account_ids: allAccounts ? null : accountIds }; if (selected) await ok(client.PATCH('/budgets/{id}', { params: { path: { id: selected.id } }, body })); else await ok(client.POST('/budgets', { body })); view = 'list'; detail = null; await load(); }
		catch (err) { error = errorText(codeOf(err)); } finally { saving = false; }
	}
	async function saveOverride(clear = false) {
		if (!detail || saving) return; saving = true;
		try { await ok(client.PUT('/budgets/{id}/carry', { params: { path: { id: detail.id }, query: { month } }, body: { amount: clear ? null : override } })); await showDetail(detail); }
		catch (err) { error = errorText(codeOf(err)); } finally { saving = false; }
	}
	async function remove() {
		if (!detail || saving || !confirm(t('budgets.delete_confirm'))) return;
		saving = true;
		try { await ok(client.DELETE('/budgets/{id}', { params: { path: { id: detail.id } } })); detail = null; selected = null; view = 'list'; await load(); }
		catch (err) { error = errorText(codeOf(err)); } finally { saving = false; }
	}
	$effect(() => {
		const includePlanned = period.includePlanned;
		if (!month && me.email) setMonth(currentLabel(me.timezone, me.monthStartDay));
		if (month && month !== shownMonth) {
			shownMonth = month;
			detail = null; selected = null; view = 'list';
			void untrack(load);
		} else if (month && includePlanned !== shownPlanned) {
			untrack(() => {
				if (view === 'detail' && selected) { detail = null; void showDetail(selected); }
				else void load();
			});
		}
		shownPlanned = includePlanned;
	});
</script>

<Shell title={t('nav.budgets')} period>
	<div class="mx-auto max-w-4xl p-4 pb-24 lg:p-8">
		{#if error}<p role="alert" class="mb-4 text-exp">{error}</p>{/if}
		{#if view === 'list'}
			<div class="mb-4 flex items-center justify-between gap-3"><h2 class="text-lg font-semibold">{t('nav.budgets')}</h2><button type="button" disabled={!month || loading} class="inline-flex min-h-11 items-center gap-2 rounded-lg bg-acct px-4 text-sm font-semibold text-white disabled:opacity-50" onclick={() => openForm()}><Plus class="size-4" aria-hidden="true" />{t('budgets.new')}</button></div>
			{#if month}<p class="-mt-2 mb-4 text-sm text-muted" data-testid="budgets-period"><span class="font-semibold text-ink">{rangeLabel(i18n.lang)}</span> · {budgets[0] ? span(budgets[0]) : spanText(bounds().from, bounds().to, i18n.lang)}</p>{/if}
			{#if loading}<Loader size="lg" label={t('common.loading')} />{:else if !budgets.length}<p class="rounded-xl border border-line/60 bg-surface p-4 text-muted">{t('budgets.empty')}</p>{:else}<ul class="space-y-3">{#each budgets as budget (budget.id)}
				<li><button type="button" class="w-full rounded-xl border border-line/60 bg-surface p-4 text-left" aria-label={budget.name} onclick={() => void showDetail(budget)}><div class="flex gap-3"><span class="grid size-9 shrink-0 place-items-center rounded-full text-white" style="background:{fallbackColors[0]}"><PiggyBank class="size-4" aria-hidden="true" /></span><div class="min-w-0 flex-1"><div class="flex flex-wrap items-baseline justify-between gap-x-3"><h3 class="font-semibold">{budget.name}</h3><span class="num text-sm font-semibold">{money(budget.limit)}</span></div><p class="text-xs text-muted">{budget.category.name} · {span(budget)}{#if !isZero(budget.carry)}<span class="ml-2 inline-flex items-center gap-1"><RotateCcw class="size-3" aria-hidden="true" />{t('budgets.available', { available: money(budget.available), limit: money(budget.limit), carry: money(budget.carry.replace('-', '')), sign: budget.carry.startsWith('-') ? '−' : '+' })}</span>{/if}</p></div></div><div class="mt-3 h-2.5 overflow-hidden rounded-full bg-surface2" role="progressbar" aria-valuenow={budget.percent} aria-valuemin="0" aria-valuemax="100"><div class="h-full rounded-full {tone(budget)}" style="width:{Math.min(budget.percent, 100)}%"></div></div><div class="mt-1.5 flex justify-between gap-3 text-sm"><span class="num text-muted">{money(budget.spent)} · {budget.percent} %</span><span class="num font-semibold {budget.status === 'over' ? 'text-exp' : budget.status === 'warn' ? 'text-amber-500' : 'text-bud'}">{leftLabel(budget)}</span></div></button></li>
			{/each}</ul>{/if}
		{:else if view === 'form'}
			<form class="mx-auto max-w-xl space-y-5 rounded-xl border border-line/60 bg-surface p-4 lg:p-6" onsubmit={save}><div class="flex items-center justify-between gap-3"><h2 class="text-xl font-semibold">{t(selected ? 'budgets.edit' : 'budgets.new')}</h2><button type="button" class="grid size-11 place-items-center rounded-lg" aria-label={t('budgets.cancel')} onclick={() => (view = selected ? 'detail' : 'list')}><X class="size-5" aria-hidden="true" /></button></div><label class="flex flex-col gap-1"><span>{t('budgets.name')}</span><input class="min-h-11 rounded-lg border border-line bg-surface2 px-3" maxlength="100" required bind:value={name} /></label><label class="flex flex-col gap-1"><span>{t('budgets.category')}</span><select class="min-h-11 rounded-lg border border-line bg-surface2 px-3" required bind:value={categoryId} onchange={() => void loadHint(categoryId)}><option value="" disabled>{t('budgets.category')}</option>{#each categories as category (category.id)}<option value={category.id}>{category.name}</option>{/each}</select></label><label class="flex flex-col gap-1"><span>{t('budgets.limit')}</span><input class="min-h-11 rounded-lg border border-line bg-surface2 px-3 num" inputmode="decimal" required bind:value={limit} /></label>{#if hint}{#if hint.months === 0 || (isZero(hint.median) && isZero(hint.mean))}<p class="text-sm text-muted">{t('budgets.no_history')}</p>{:else}<p class="text-sm text-muted">{t('budgets.hint', { median: money(hint.median), mean: money(hint.mean) })}</p>{/if}{/if}<fieldset class="space-y-2"><legend>{t('budgets.accounts')}</legend><label class="flex min-h-11 items-center gap-3"><input class="size-5 accent-acct" type="checkbox" checked={allAccounts} onchange={(event) => { allAccounts = event.currentTarget.checked; if (allAccounts) accountIds = []; }} /><span>{t('panel.all_accounts')}</span></label>{#if !allAccounts}<div class="space-y-2 pl-7">{#each accounts as account (account.id)}<label class="flex min-h-11 items-center gap-3"><input class="size-5 accent-acct" type="checkbox" value={account.id} bind:group={accountIds} /><span>{account.name}</span></label>{/each}</div>{/if}</fieldset><label class="flex items-start gap-3"><input class="mt-1 size-5 accent-acct" type="checkbox" aria-label={t('budgets.carry')} bind:checked={carry} /><span><span class="block font-medium">{t('budgets.carry')}</span><span class="block text-sm text-muted">{t('budgets.carry_hint')}</span></span></label><div class="flex gap-3"><button class="min-h-11 rounded-lg bg-acct px-4 text-sm font-semibold text-white disabled:opacity-50" disabled={saving} aria-busy={saving}><Busy busy={saving} label={t('common.saving')}>{t('common.save')}</Busy></button><button type="button" class="min-h-11 rounded-lg px-4 text-sm font-semibold" onclick={() => (view = selected ? 'detail' : 'list')}>{t('common.cancel')}</button></div></form>
		{:else if detail}
			<div class="mx-auto max-w-3xl space-y-5"><div class="flex flex-wrap items-start justify-between gap-3"><div><h2 class="text-2xl font-semibold">{detail.name}</h2><p class="text-sm text-muted">{detail.category.name} · {money(detail.limit)} · {span(detail)}</p></div><div class="flex gap-1"><button type="button" class="grid size-11 place-items-center rounded-lg" aria-label={t('budgets.edit')} onclick={() => openForm(detail)}><Pencil class="size-5" aria-hidden="true" /></button><button type="button" class="grid size-11 place-items-center rounded-lg text-exp" aria-label={t('common.delete')} disabled={saving} aria-busy={saving} onclick={() => void remove()}>{#if saving}<Loader size="sm" />{:else}<Trash2 class="size-5" aria-hidden="true" />{/if}</button></div></div><p class="inline-block rounded-full bg-surface2 px-3 py-1 num font-semibold">{leftLabel(detail)}</p><section class="rounded-xl border border-line/60 bg-surface p-4"><h3 class="mb-3 font-semibold">{t('budgets.daily')}</h3><DailyBars days={dailyDays(detail.from, detail.to, detail.days)} {today} /></section><section class="rounded-xl border border-line/60 bg-surface p-4"><h3 class="mb-3 font-semibold">{t('budgets.history')}</h3><ul class="space-y-2">{#each detail.history as item (item.month)}<li class="flex justify-between gap-3 text-sm"><span>{historyMonth(item.month)}</span><span class="num text-muted">{money(item.spent)} / {money(item.available)}</span></li>{/each}</ul></section>{#if detail.carry_on}<section class="rounded-xl border border-line/60 bg-surface p-4"><h3 class="font-semibold">{t('budgets.carry_from')}</h3><p class="num mt-1 text-sm text-muted">{money(detail.carry)}</p><label class="mt-3 flex flex-col gap-1"><span class="text-sm">{t('budgets.override_carry')}</span><input class="min-h-11 rounded-lg border border-line bg-surface2 px-3 num" inputmode="decimal" bind:value={override} /></label><div class="mt-3 flex flex-wrap gap-2"><button type="button" class="min-h-11 rounded-lg bg-acct px-4 text-sm font-semibold text-white" disabled={saving} onclick={() => void saveOverride()} aria-busy={saving}><Busy busy={saving} label={t('common.saving')}>{t('budgets.save_override')}</Busy></button><button type="button" class="min-h-11 rounded-lg px-4 text-sm font-semibold" disabled={saving} onclick={() => void saveOverride(true)}>{t('budgets.clear_override')}</button></div></section>{/if}</div>
		{:else if loading}<Loader label={t('common.loading')} />
		{/if}
	</div>
</Shell>
