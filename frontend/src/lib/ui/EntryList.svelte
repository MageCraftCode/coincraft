<script lang="ts">
	import { sliceColors } from '#lib/palette.ts';
	import Loader from '#lib/ui/Loader.svelte';
	import { ChartPie, ChevronDown, ChevronUp, Search } from '@lucide/svelte';
	import { page } from '$app/state';
	import { onMount, untrack, type Snippet } from 'svelte';
	import { MediaQuery } from 'svelte/reactivity';
	import EntryForm from '#lib/EntryForm.svelte';
	import { ApiError, client, codeOf, ok, type Schemas } from '#lib/api.ts';
	import { groupByDay, listed, matches, permille } from '#lib/entries.ts';
	import { errorText, i18n, t } from '#lib/i18n.svelte.ts';
	import { formatMoney, unsigned } from '#lib/money.ts';
	import { me } from '#lib/me.svelte.ts';
	import { connectivity } from '#lib/connectivity.svelte.ts';
	import { period, pruneExcluded, rangeQuery, rangeText } from '#lib/period.svelte.ts';
	import { loadSummary, summary } from '#lib/summary.svelte.ts';
	import { offlineState } from '#lib/offline/state.svelte.ts';
	import { onOfflineInvalidation } from '#lib/offline/db.ts';
	import { offlineTimestamp } from '#lib/offline/time.ts';
	import { cachedSnapshot } from '#lib/offline/repository.ts';
	import DayGroup from './DayGroup.svelte';
	import Donut from './Donut.svelte';
	import EntryRow from './EntryRow.svelte';
	import RuleDialog from './RuleDialog.svelte';
	import Shell from './Shell.svelte';
	import TransferForm from './TransferForm.svelte';
	import Tabs from './Tabs.svelte';

	// `home` turns the list into the Resumen page: its own main column, with the list in the desktop right panel.
	let { kind, home }: { kind: 'expense' | 'income' | 'all'; home?: Snippet<[{ recent: Schemas['EntryOut'][]; categories: Schemas['CategoryOut'][]; open: (e: Schemas['EntryOut']) => void; loading: boolean; error: string; retry: () => void }]> } = $props();
	const expense = $derived(kind === 'expense');
	const mixed = $derived(kind === 'all');
	const desktop = new MediaQuery('min-width: 1024px');
	let entries = $state<Schemas['EntryOut'][]>([]),
		rule = $state<Schemas['RuleOut'] | null>(null),
		categories = $state<Schemas['CategoryOut'][]>([]),
		accounts = $state<Schemas['AccountOut'][]>([]),
		transfer = $state<{ id: string; out?: Schemas['EntryOut']; inn?: Schemas['EntryOut'] } | null>(null),
		tab = $state('date'),
		query = $state(''),
		plannedOpen = $state(true),
		searching = $state(false),
		open = $state(new Set<string>()),
		withAttachments = $state(new Set<string>()),
		selected = $state<Schemas['EntryOut'] | null>(null),
		error = $state(''),
		referenceError = $state(''),
		loading = $state(true);

	const catById = $derived(new Map(categories.map((c) => [c.id, c])));
	const all = $derived(listed(entries, kind));
	const plainCount = $derived(all.filter((e) => e.kind !== 'transfer').length); // transfers are listed but are not expenses or incomes
	const shown = $derived(all.filter((e) => matches(e, query)));
	const planned = $derived(shown.filter((e) => e.planned));
	const dated = $derived(shown.filter((e) => !e.planned));
	const data = $derived(summary.data);
	const total = $derived(data ? (expense ? data.expenses : data.incomes) : '0');
	const money = (v: string) => formatMoney(unsigned(v), data?.currency ?? 'CRC', i18n.lang);
	// The backend sends no name for the uncategorised bucket.
	const catName = (c: { id?: string | null; name: string }) => (c.id ? c.name : t('entries.no_category'));
	const cats = $derived((data?.categories ?? []).filter((c) => mixed || c.kind === kind));
	const colors = $derived.by(() => {
		const list = sliceColors(cats.map((c) => ({ id: c.id })));
		return new Map(cats.map((c, i) => [c.id ?? null, list[i]]));
	});
	const colorOf = (id: string | null | undefined) => colors.get(id ?? null) ?? sliceColors([{ id }])[0];
	const catKey = ({ id, kind }: Schemas['CategorySum']) => `${kind}:${id ?? 'none'}`;
	const catEntries = (c: Schemas['CategorySum']) => shown.filter((e) => e.kind === c.kind && (e.category?.id ?? null) === (c.id ?? null));
	const pct = (c: Schemas['CategorySum']) => permille(c.sum, c.kind === 'expense' ? data?.expenses ?? '0' : data?.incomes ?? '0') / 10;
	const visibleCats = $derived(cats.filter((c) => !query.trim() || catEntries(c).length));
	const groups = $derived(data ? groupByDay(dated, data.days, kind, data.today, i18n.lang) : []);
	const recent = $derived([...planned.slice(0, 2), ...(data ? groups.flatMap((g) => g.items) : dated)].slice(0, 5));
	const donutLabel = $derived(t(expense ? 'lists.donut_expenses' : 'lists.donut_incomes', { items: cats.slice(0, 5).map((c) => `${catName(c)} ${Math.round(pct(c))}%`).join(', ') }));
	const count = $derived(t(expense ? 'lists.expenses_count' : 'lists.incomes_count', { n: String(plainCount) }));

	let latest = 0,
		latestReferences = 0,
		loadedUser = '',
		loadedQuery = '';
	function clearLoadedData() {
		latest++;
		latestReferences++;
		entries = [];
		categories = [];
		accounts = [];
		error = '';
		referenceError = '';
		loading = false;
	}
	onMount(() =>
		onOfflineInvalidation((message) => {
			const identityChanged = message.type === 'identity' && message.userId !== me.id;
			const dataCleared = (message.type === 'cleared' || message.type === 'opted-out') && message.userId === me.id;
			if (identityChanged || dataCleared) {
				clearLoadedData();
				if (message.type === 'opted-out') error = t('offline.not_downloaded');
			}
		})
	);
	async function loadEntries() {
		if (!period.month && !period.from) return;
		const mine = ++latest;
		try {
			const list = await ok(client.GET('/entries', { params: { query: rangeQuery() } }));
			if (mine !== latest) return; // a slower older range must not overwrite the current one
			entries = list;
			error = '';
		} catch (err) {
			if (mine !== latest) return;
			if (!(err instanceof ApiError && err.status < 500) && me.id) {
				try {
					const cached = await cachedSnapshot(me.id, rangeQuery());
					if (mine !== latest) return;
					if (cached) {
						const excluded = new Set(period.excluded);
						entries = cached.entries.filter((entry) => !excluded.has(entry.account_id));
						categories = cached.categories;
						accounts = cached.accounts;
						error = '';
						referenceError = '';
						return;
					}
				} catch (storageError) {
					offlineState.error = 'storage';
					console.error('Offline entries read failed', storageError);
				}
			}
			error = typeof navigator !== 'undefined' && (!navigator.onLine || connectivity.status === 'offline' || connectivity.status === 'serverUnavailable') ? t('offline.not_downloaded') : errorText(codeOf(err));
		} finally {
			if (mine === latest) loading = false;
		}
	}
	// Reads the period synchronously, so a month or account change re-runs it.
	$effect(() => {
		const userId = me.id;
		const queryKey = JSON.stringify(rangeQuery());
		if (loadedUser && loadedUser !== userId) clearLoadedData();
		else if (loadedQuery && loadedQuery !== queryKey) {
			latest++;
			entries = [];
			error = '';
			loading = true;
		}
		loadedUser = userId;
		loadedQuery = queryKey;
		void loadEntries();
	});
	async function loadReferences() {
		const mine = ++latestReferences;
		try {
			const [c, a] = await Promise.all([ok(client.GET('/categories')), ok(client.GET('/accounts'))]);
			if (mine !== latestReferences) return;
			categories = c;
			accounts = a;
			referenceError = '';
			pruneExcluded(a.filter((x) => !x.archived).map((x) => x.id)); // stored ids of vanished accounts must not hide everything
		} catch (err) {
			if (mine !== latestReferences) return;
			if (!(err instanceof ApiError && err.status < 500) && me.id) {
				try {
					const cached = await cachedSnapshot(me.id, rangeQuery());
					if (mine !== latestReferences) return;
					if (cached) {
						categories = cached.categories;
						accounts = cached.accounts;
						referenceError = '';
						return;
					}
				} catch (storageError) {
					offlineState.error = 'storage';
					console.error('Offline reference read failed', storageError);
				}
			}
			referenceError = typeof navigator !== 'undefined' && (!navigator.onLine || connectivity.status === 'offline' || connectivity.status === 'serverUnavailable') ? t('offline.not_downloaded') : errorText(codeOf(err));
		}
	}
	$effect(() => {
		me.id;
		void loadReferences();
	});
	const reload = async () => void (await Promise.all([loadEntries(), loadReferences()]));
	const saved = async () => void (await Promise.all([loadEntries(), loadSummary()]));
	// shortcut: the paperclip only appears after the entry was opened once (no per-row attachment count in the API); add the count to EntryOut when lists need it.
	function markAttachments(id: string, has: boolean) {
		const next = new Set(withAttachments);
		if (has) next.add(id);
		else next.delete(id);
		withAttachments = next;
	}
	async function openRule(id: string) {
		try {
			rule = (await ok(client.GET('/rules'))).find((r) => r.id === id) ?? null;
		} catch (err) {
			error = errorText(codeOf(err));
		}
	}
	const ruleSaved = async () => {
		rule = null;
		await saved();
	};
	// "From ⇄ To": this leg's account and the pair leg's, which can be missing (one-sided transfer) when the other account is not visible.
	function openEntry(e: Schemas['EntryOut'], pair = entries.find((x) => x.id === e.transfer_pair_id)) {
		if (e.projection) {
			if (e.rule_id) void openRule(e.rule_id);
			return;
		}
		if (e.kind !== 'transfer') return void (selected = e);
		const [out, inn] = e.amount.startsWith('-') ? [e, pair] : [pair, e];
		transfer = { id: e.id, out, inn };
	}
	// A link (?entry=<id>, from a notification or a budget) opens that entry; one outside the listed
	// period or accounts is fetched on its own.
	const linked = $derived(page.url.searchParams.get('entry'));
	let opened = $state<string | null>(null);
	$effect(() => {
		if (!linked || linked === opened) return;
		const e = entries.find((x) => x.id === linked);
		if (!e && loading) return;
		opened = linked;
		if (e) untrack(() => openEntry(e));
		else void openLinked(linked);
	});
	async function openLinked(id: string) {
		try {
			const get = (id: string) => ok(client.GET('/entries/{id}', { params: { path: { id } } }));
			const e = await get(id);
			// the other leg can be on an account the viewer cannot see: open this one alone
			openEntry(e, e.transfer_pair_id ? await get(e.transfer_pair_id).catch(() => undefined) : undefined);
		} catch {
			// deleted, unshared or a not-yet-recorded occurrence: the list itself is the answer
		}
	}
	function transferName(e: Schemas['EntryOut']): string | undefined {
		const name = (id?: string) => accounts.find((a) => a.id === id)?.name;
		const pair = entries.find((x) => x.id === e.transfer_pair_id);
		const [from, to] = e.amount.startsWith('-') ? [e, pair] : [pair, e];
		return from && to ? `${name(from.account_id) ?? '?'} ⇄ ${name(to.account_id) ?? '?'}` : undefined;
	}
	function toggle(key: string) {
		const next = new Set(open);
		if (!next.delete(key)) next.add(key);
		open = next;
	}
</script>

{#snippet row(e: Schemas['EntryOut'])}
	<li><EntryRow entry={e} category={e.category ? catById.get(e.category.id) : undefined} transfer={e.kind === 'transfer' ? transferName(e) : undefined} attachment={withAttachments.has(e.id)} onopen={openEntry} /></li>
{/snippet}

{#snippet list()}
	<div class="sticky top-0 z-10 bg-bg">
		<Tabs
			label={t('lists.tabs')}
			items={[
				['date', t('lists.by_date')],
				['category', t('lists.by_category')]
			]}
			selected={tab}
			onselect={(k) => (tab = k)}
		/>
		{#if searching}
			<!-- svelte-ignore a11y_autofocus (the user just asked for the search box) -->
			<input type="search" autofocus aria-label={t('lists.search')} bind:value={query} class="m-2 w-[calc(100%-1rem)] rounded-lg border border-line bg-surface px-3 py-2" />
		{/if}
	</div>
	<div role="tabpanel" id="panel-{tab}" aria-labelledby="tab-{tab}">
		{#if summary.cachedAt && offlineState.cachedProfile}<p class="px-4 pt-3 text-xs text-muted">{t('offline.cached_as_of', { date: offlineTimestamp(summary.cachedAt, offlineState.cachedProfile.timezone, i18n.lang) })}</p>{/if}
		{#if error || referenceError}<p role="alert" class="p-4 text-exp">{referenceError || error}</p>{/if}
		{#if !data && summary.error === 'offline_summary_unavailable'}
			<p role="status" class="p-4 text-muted">{t('offline.summary_unavailable')}</p>
			{#if loading}<Loader size="lg" label={t('common.loading')} />
			{:else if query.trim() && !shown.length}<p class="p-4 text-muted">{t('lists.no_results', { q: query.trim() })}</p>
			{:else if !shown.length}<p class="p-4 text-muted">{t('lists.empty')}</p>
			{:else}<ul class="mx-2 divide-y divide-line/60 overflow-hidden rounded-xl border border-line/60 bg-surface">{#each shown as e (e.id)}{@render row(e)}{/each}</ul>{/if}
		{:else if !data && summary.error}<p class="p-4 text-muted">{summary.error === 'offline_not_downloaded' ? t('offline.not_downloaded') : errorText(summary.error)}</p>
		{:else if loading || !data}<Loader size="lg" label={t('common.loading')} />
		{:else if query.trim() && !shown.length}<p class="p-4 text-muted">{t('lists.no_results', { q: query.trim() })}</p>
		{:else if !all.length}<p class="p-4 text-muted">{t('lists.empty')}</p>
		{:else if tab === 'date'}
			{#if planned.length}
				<section class="mx-2 mt-3 overflow-hidden rounded-xl border border-line bg-surface">
					<button type="button" aria-expanded={plannedOpen} class="flex w-full items-center gap-2 px-4 py-3 text-left text-sm font-semibold" onclick={() => (plannedOpen = !plannedOpen)}><span class="flex-1">{t('lists.planned_in', { range: rangeText(i18n.lang) })}</span>{#if plannedOpen}<ChevronUp class="size-4 text-muted" aria-hidden="true" />{:else}<ChevronDown class="size-4 text-muted" aria-hidden="true" />{/if}</button>
					{#if plannedOpen}<ul class="divide-y divide-line/60">{#each planned as e (e.id)}{@render row(e)}{/each}</ul>{/if}
				</section>
			{/if}
			{#each groups as g (g.date)}
				<DayGroup label={g.label} total={g.total} currency={data.currency}>
					{#each g.items as e (e.id)}{@render row(e)}{/each}
				</DayGroup>
			{/each}
		{:else}
			<ul class="mx-2 mt-4 divide-y divide-line/60 overflow-hidden rounded-xl border border-line/60 bg-surface">
				{#each visibleCats as c (catKey(c))}
					{@const key = catKey(c)}
					{@const Chevron = open.has(key) ? ChevronUp : ChevronDown}
					<li>
						<button type="button" aria-expanded={open.has(key)} class="flex w-full items-center gap-3 px-4 py-3 text-left" onclick={() => toggle(key)}>
							<span class="size-3 shrink-0 rounded-full" style="background:{colorOf(c.id)}"></span>
							<span class="min-w-0 flex-1">
								<span class="flex justify-between gap-2"><span class="text-[15px] font-semibold">{catName(c)}</span><span class="num font-semibold {c.kind === 'expense' ? 'text-exp' : 'text-inc'}">{money(c.sum)}</span></span>
								<span class="mt-1.5 flex items-center gap-2">
									<span class="h-1.5 flex-1 overflow-hidden rounded-full bg-surface2"><span class="block h-full rounded-full" style="width:{pct(c)}%;background:{colorOf(c.id)}"></span></span>
									<span class="num w-14 text-right text-xs text-muted">{Math.round(pct(c))} % · {c.count}</span>
								</span>
							</span>
							<Chevron class="size-4 text-muted" aria-hidden="true" />
						</button>
						{#if open.has(key)}<ul class="divide-y divide-line/60 bg-bg/50">{#each catEntries(c) as e (e.id)}{@render row(e)}{/each}</ul>{/if}
					</li>
				{/each}
			</ul>
		{/if}
	</div>
	<div class="h-24"></div>
{/snippet}

{#snippet search()}
	<button type="button" class="grid size-11 place-items-center rounded-lg text-muted" aria-label={t('header.search')} aria-expanded={searching} onclick={() => ((searching = !searching), searching || (query = ''))}><Search class="size-5" aria-hidden="true" /></button>
{/snippet}

{#snippet rightSidebar()}{@render list()}{/snippet}

<Shell title={t(home ? 'nav.overview' : mixed ? 'nav.movements' : expense ? 'nav.expenses' : 'nav.incomes')} fab={kind === 'income' ? 'income' : 'expense'} period {search} right={desktop.current && (!mixed || home) ? rightSidebar : undefined} onwrite={reload}>
	{#if home}
		{@render home({ recent, categories, open: openEntry, loading, error, retry: loadEntries })}
	{:else if mixed}
		<div class="mx-auto max-w-4xl">
			{#if data}
				<dl class="grid grid-cols-3 gap-2 px-4 py-3 text-sm lg:px-8 lg:py-5">
					<div><dt class="text-muted">{t('nav.incomes')}</dt><dd class="num font-semibold text-inc">{money(data.incomes)}</dd></div>
					<div><dt class="text-muted">{t('nav.expenses')}</dt><dd class="num font-semibold text-exp">{money(data.expenses)}</dd></div>
					<div><dt class="text-muted">{t('resumen.net')}</dt><dd class="num font-semibold">{formatMoney(data.left, data.currency, i18n.lang)}</dd></div>
				</dl>
			{/if}
			{@render list()}
		</div>
	{:else if desktop.current}
		<div class="max-w-2xl p-8">
			{#if data}
				<div class="flex items-center gap-8">
					<Donut slices={cats.map((c) => ({ sum: c.sum, color: colorOf(c.id) }))} {total} label={donutLabel}>
						<div><p class="num text-xl font-semibold">{money(total)}</p><p class="text-xs text-muted">{count}</p></div>
					</Donut>
					<ul class="space-y-2 text-sm">
						{#each cats.slice(0, 6) as c (catKey(c))}
							<li class="flex items-center gap-2"><span class="size-3 rounded-full" style="background:{colorOf(c.id)}"></span><span class="w-36 truncate text-muted">{catName(c)}</span><span class="num">{Math.round(pct(c))} %</span></li>
						{/each}
					</ul>
				</div>
				<dl class="mt-8 grid grid-cols-2 gap-4">
					<div class="rounded-xl border border-line/60 bg-surface p-4"><dt class="text-xs text-muted">{t('lists.total_period')}</dt><dd class="num mt-1 text-lg font-semibold {expense ? 'text-exp' : 'text-inc'}">{money(total)}</dd></div>
					<div class="rounded-xl border border-line/60 bg-surface p-4"><dt class="text-xs text-muted">{t('lists.movements')}</dt><dd class="num mt-1 text-lg font-semibold">{plainCount}</dd></div>
				</dl>
				<a href={expense ? '/graphs/expenses' : '/graphs/incomes'} class="mt-6 inline-flex items-center gap-2 text-sm font-semibold text-acct"><ChartPie class="size-4" aria-hidden="true" />{t(expense ? 'lists.graphs_expenses' : 'lists.graphs_incomes')}</a>
			{/if}
		</div>
	{:else}
		{#if data}
			<div class="flex items-baseline justify-between px-4 py-3"><span class="num text-2xl font-semibold {expense ? 'text-exp' : 'text-inc'}">{money(total)}</span><span class="text-xs text-muted">{count}</span></div>
		{/if}
		{@render list()}
	{/if}
</Shell>

{#if selected}
	<EntryForm kind={selected.kind === 'income' || (selected.kind === 'transfer' && !selected.amount.startsWith('-')) ? 'income' : 'expense'} entry={selected} onclose={() => (selected = null)} onsaved={saved} onattachments={markAttachments} />
{/if}
{#if rule}
	<RuleDialog {rule} {categories} onsaved={ruleSaved} onclose={() => (rule = null)} />
{/if}
{#if transfer}
	<TransferForm {accounts} timezone={me.timezone} edit={transfer} onclose={() => (transfer = null)} onsaved={saved} />
{/if}
