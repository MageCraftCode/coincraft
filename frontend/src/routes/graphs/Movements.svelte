<script lang="ts">
	import Busy from '#lib/ui/Busy.svelte';
	import Loader from '#lib/ui/Loader.svelte';
	import RuleDialog from '#lib/ui/RuleDialog.svelte';
	import { ArrowDown, ArrowUp, ChevronDown, ChevronsUpDown, Funnel, RotateCcw, X } from '@lucide/svelte';
	import EntryForm from '#lib/EntryForm.svelte';
	import { client, codeOf, ok, type Schemas } from '#lib/api.ts';
	import { iconFor } from '#lib/categoryIcons.ts';
	import { errorText, i18n, t } from '#lib/i18n.svelte.ts';
	import { formatMoney, unsigned } from '#lib/money.ts';
	import { period, rangeLabel, rangeQuery } from '#lib/period.svelte.ts';

	type Sort = 'date' | 'description' | 'category' | 'tag' | 'amount';
	type Dir = 'asc' | 'desc';
	let {
		kind,
		category,
		tag,
		categories,
		categoryName,
		tagName,
		version,
		missingRate,
		onclearcategory,
		oncleartag,
		onchanged
	}: {
		kind: 'expense' | 'income';
		category: string | null;
		tag: string | null;
		categories: Schemas['CategoryOut'][];
		categoryName: string;
		tagName: string;
		version: number;
		missingRate: number;
		onclearcategory: () => void;
		oncleartag: () => void;
		onchanged: () => void;
	} = $props();
	const PAGE = 20;
	const SORTS: { key: Sort; label: 'graphs.col_date' | 'graphs.col_description' | 'graphs.col_category' | 'graphs.col_tags' | 'graphs.col_amount' }[] = [
		{ key: 'date', label: 'graphs.col_date' },
		{ key: 'description', label: 'graphs.col_description' },
		{ key: 'category', label: 'graphs.col_category' },
		{ key: 'tag', label: 'graphs.col_tags' },
		{ key: 'amount', label: 'graphs.col_amount' }
	];
	const defaultDir = (s: Sort): Dir => (s === 'date' || s === 'amount' ? 'desc' : 'asc');
	let sort = $state<Sort>('date'),
		dir = $state<Dir>('desc'),
		items = $state<Schemas['EntryOut'][]>([]),
		total = $state('0.00'),
		count = $state(0),
		currency = $state('CRC'),
		loaded = $state(false),
		busy = $state(false),
		// The previous selection's figures stay hidden (space kept) until the new ones arrive; a sort change keeps them dimmed instead.
		hide = $state(false),
		slow = $state(false),
		error = $state(''),
		rule = $state<Schemas['RuleOut'] | null>(null),
		selected = $state<Schemas['EntryOut'] | null>(null);
	let latest = 0,
		lastContext = '',
		slowTimer: ReturnType<typeof setTimeout> | undefined;
	const expense = $derived(kind === 'expense');
	const catById = $derived(new Map(categories.map((c) => [c.id, c])));
	const money = (v: string, cur = currency) => formatMoney(unsigned(v), cur, i18n.lang);
	const dirWord = (d: Dir) => t(d === 'asc' ? 'graphs.dir_asc' : 'graphs.dir_desc');
	const label = (s: Sort) => t(SORTS.find((x) => x.key === s)!.label);
	const countText = $derived(t(`graphs.count_${kind}_${count === 1 ? 'one' : 'other'}` as 'graphs.count_expense_one', { n: String(count) }));
	const accountsText = $derived(period.excluded.length ? t('graphs.accounts_excluded', { n: String(period.excluded.length) }) : t('panel.all_accounts'));
	const catName = (e: Schemas['EntryOut']) => e.category?.name ?? t('entries.no_category');
	const query = (offset: number) => ({ kind, ...rangeQuery(), ...(category ? { category } : {}), ...(tag ? { tag } : {}), sort, dir, limit: PAGE, offset });

	async function load(more: boolean, fresh = false) {
		const mine = ++latest;
		busy = true;
		if (fresh) hide = true;
		slow = false;
		clearTimeout(slowTimer);
		slowTimer = setTimeout(() => (slow = mine === latest), 200);
		try {
			const data = await ok(client.GET('/graphs/entries', { params: { query: query(more ? items.length : 0) } }));
			if (mine !== latest) return; // a slower older request must not overwrite the current one
			items = more ? [...items, ...data.items] : data.items;
			({ total, count, currency } = data);
			error = '';
			hide = false;
			loaded = true;
		} catch (err) {
			if (mine === latest) error = errorText(codeOf(err));
		} finally {
			if (mine === latest) {
				busy = false;
				slow = false;
				clearTimeout(slowTimer);
			}
		}
	}
	// Any filter, sort, period or saved-entry change starts again at the first page.
	$effect(() => {
		void [sort, dir];
		const context = JSON.stringify([kind, category, tag, version, rangeQuery()]);
		const fresh = context !== lastContext;
		lastContext = context;
		if (period.month || period.from) void load(false, fresh);
	});
	$effect(() => () => clearTimeout(slowTimer));
	function sortBy(s: Sort) {
		if (s === sort) dir = dir === 'asc' ? 'desc' : 'asc';
		else [sort, dir] = [s, defaultDir(s)];
	}
	async function open(e: Schemas['EntryOut']) {
		if (!e.projection) {
			selected = e;
			return;
		}
		try {
			rule = (await ok(client.GET('/rules'))).find((r) => r.id === e.rule_id) ?? null;
		} catch (err) {
			error = errorText(codeOf(err));
		}
	}
	const openable = (e: Schemas['EntryOut']) => e.kind !== 'transfer' && (!e.projection || !!e.rule_id);
	const clearAll = () => {
		oncleartag();
		onclearcategory();
	};
</script>

{#snippet chip(text: string, clear?: () => void)}
	<span class="inline-flex min-h-8 items-center gap-1 rounded-full bg-surface2 pl-3 text-sm {clear ? 'pr-1' : 'pr-3'}">{text}{#if clear}<button type="button" aria-label={t('graphs.remove_filter', { name: text })} class="grid size-7 place-items-center rounded-full text-muted hover:bg-line/40 focus-visible:ring-2 focus-visible:ring-acc" onclick={clear}><X class="size-4" aria-hidden="true" /></button>{/if}</span>
{/snippet}
{#snippet tagCell(e: Schemas['EntryOut'])}
	{#each e.tags as tg (tg.id)}<span class="whitespace-nowrap rounded-full bg-surface2 px-2 py-0.5 text-xs text-muted">{tg.name}</span>{:else}<span class="text-muted"><span aria-hidden="true">—</span><span class="sr-only">{t('graphs.no_tag')}</span></span>{/each}
{/snippet}
{#snippet amountCell(e: Schemas['EntryOut'])}
	<span class="num font-semibold {expense ? 'text-exp' : 'text-inc'}">{money(e.amount, e.currency)}</span>
	{#if e.currency !== e.main_currency && e.amount_main != null}<span class="num block text-xs text-muted">≈ {money(e.amount_main, e.main_currency)}</span>{/if}
{/snippet}
{#snippet plannedLabel(e: Schemas['EntryOut'])}
	{#if e.planned}<span class="block text-xs font-medium text-bud">{t('planning.planned')}</span>{/if}
{/snippet}
{#snippet dot(e: Schemas['EntryOut'], size: string, icon: string)}
	{@const c = e.category ? catById.get(e.category.id) : undefined}
	{@const Icon = iconFor(c?.icon)}
	<span class="grid shrink-0 place-items-center rounded-full text-white {size}" style="background:{c?.color ?? '#64748b'}"><Icon class={icon} aria-hidden="true" /></span>
{/snippet}

<section aria-label={t('graphs.movements')} class="overflow-hidden rounded-xl border border-line/60 bg-surface">
	<div class="px-4 pb-3 pt-4">
		<div class="flex flex-wrap items-baseline justify-between gap-x-4 gap-y-1">
			<h2 class="text-lg font-semibold">{t('graphs.movements')}</h2>
			<p class="text-sm text-muted" aria-live="polite"><span class:invisible={hide} data-testid="movs-count" class="num font-semibold text-ink">{countText}</span> · {t('graphs.total')} <span class:invisible={hide} data-testid="movs-total" class="num font-semibold {expense ? 'text-exp' : 'text-inc'}">{money(total)}</span></p>
		</div>
		<div class="mt-3 flex flex-wrap gap-2">
			{@render chip(rangeLabel(i18n.lang))}
			{@render chip(accountsText)}
			{#if category}{@render chip(categoryName, onclearcategory)}{/if}
			{#if tag}{@render chip(`#${tagName}`, oncleartag)}{/if}
		</div>
	</div>
	{#if error}<div class="px-4 pb-4"><p role="alert" class="text-exp">{error}</p><button type="button" aria-busy={busy} class="mt-3 min-h-11 rounded-lg px-3 text-sm font-semibold text-acct hover:bg-surface2" aria-label={t('graphs.movements_retry')} onclick={() => void load(false, true)}>{t('common.retry')}</button></div>{/if}
	<div class="relative" class:invisible={hide} aria-busy={busy}>
	{#if hide && slow}<div class="visible absolute inset-x-0 top-0 z-10 flex justify-center pt-6"><Loader label={t('common.loading')} /></div>{/if}
	{#if !loaded && !error}<div class="px-4 pb-4"><Loader label={t('common.loading')} /></div>
	{:else if loaded && !items.length}
		<div class="border-t border-line px-4 py-12 text-center">
			<span class="mx-auto mb-3 grid size-12 place-items-center rounded-full bg-surface2 text-muted"><Funnel class="size-6" aria-hidden="true" /></span>
			<p class="font-semibold">{t('graphs.movements_empty')}</p>
			<p class="mx-auto mt-1 max-w-xs text-sm text-muted">{t('graphs.movements_empty_hint')}</p>
			{#if category || tag}<button type="button" class="mt-4 inline-flex min-h-11 items-center gap-2 rounded-lg border border-line px-4 text-sm font-semibold hover:bg-surface2" onclick={clearAll}><RotateCcw class="size-4" aria-hidden="true" />{t('graphs.clear_filters')}</button>{/if}
		</div>
	{:else if loaded}
		<div class="hidden lg:block" class:opacity-60={busy}>
			<table aria-label={t('graphs.movements_label')} class="w-full table-fixed text-sm">
				<colgroup><col class="w-36" /><col /><col class="w-52" /><col class="w-52" /><col class="w-36" /></colgroup>
				<thead>
					<tr>
						{#each SORTS as s (s.key)}
							{@const on = s.key === sort}
							<th scope="col" aria-sort={on ? (dir === 'asc' ? 'ascending' : 'descending') : 'none'} class="sticky top-0 z-10 border-b border-line bg-surface p-0 text-sm font-semibold {s.key === 'amount' ? 'text-right' : 'text-left'}">
								<button type="button" class="flex min-h-11 w-full items-center gap-1.5 px-3 focus-visible:ring-2 focus-visible:ring-acc {s.key === 'amount' ? 'justify-end' : ''} {on ? '' : 'text-muted hover:text-ink'}" onclick={() => sortBy(s.key)}>
									{t(s.label)}
									{#if on}{#if dir === 'asc'}<ArrowUp class="size-4 text-acct" aria-hidden="true" />{:else}<ArrowDown class="size-4 text-acct" aria-hidden="true" />{/if}{:else}<ChevronsUpDown class="size-4 opacity-60" aria-hidden="true" />{/if}
									<span class="sr-only">{on ? t('graphs.sort_active', { dir: dirWord(dir) }) : t('graphs.sort_inactive', { col: t(s.label).toLowerCase() })}</span>
								</button>
							</th>
						{/each}
					</tr>
				</thead>
				<tbody class="divide-y divide-line/60">
					{#each items as e (e.id)}
						<tr class="hover:bg-surface2/60" data-testid="movs-row">
							<td class="num whitespace-nowrap px-3 py-2.5 text-muted">{e.when}</td>
							<td class="truncate px-3 py-2.5">
								{#if openable(e)}<button type="button" class="max-w-full truncate text-left hover:underline focus-visible:ring-2 focus-visible:ring-acc" onclick={() => open(e)}>{e.description || catName(e)}</button>{:else}{e.description || catName(e)}{/if}
								{@render plannedLabel(e)}
							</td>
							<td class="px-3 py-2.5"><span class="inline-flex min-w-0 items-center gap-2">{@render dot(e, 'size-6', 'size-3.5')}<span class="truncate">{catName(e)}</span></span></td>
							<td class="px-3 py-2.5"><span class="flex flex-wrap gap-1">{@render tagCell(e)}</span></td>
							<td class="px-3 py-2.5 text-right">{@render amountCell(e)}</td>
						</tr>
					{/each}
				</tbody>
			</table>
		</div>
		<div class="lg:hidden" class:opacity-60={busy}>
			<div class="sticky top-0 z-10 flex items-center gap-2 border-y border-line bg-surface px-4 py-2">
				<label for="movs-sort" class="shrink-0 text-sm text-muted">{t('graphs.sort_by')}</label>
				<span class="relative min-w-0 flex-1">
					<select id="movs-sort" value={sort} class="min-h-11 w-full appearance-none rounded-lg border border-line bg-bg pl-3 pr-9 text-sm" onchange={(ev) => sortBy(ev.currentTarget.value as Sort)}>
						{#each SORTS as s (s.key)}<option value={s.key}>{t(s.label)}</option>{/each}
					</select>
					<span class="pointer-events-none absolute right-2.5 top-1/2 -translate-y-1/2 text-muted"><ChevronDown class="size-4" aria-hidden="true" /></span>
				</span>
				<button type="button" aria-label={t('graphs.sort_flip', { dir: dirWord(dir) })} class="grid size-11 shrink-0 place-items-center rounded-lg border border-line focus-visible:ring-2 focus-visible:ring-acc" onclick={() => (dir = dir === 'asc' ? 'desc' : 'asc')}>{#if dir === 'asc'}<ArrowUp class="size-5 text-acct" aria-hidden="true" />{:else}<ArrowDown class="size-5 text-acct" aria-hidden="true" />{/if}</button>
			</div>
			<ul class="divide-y divide-line/60">
				{#each items as e (e.id)}
					{#snippet body()}
						{@render dot(e, 'size-9', 'size-4')}
						<span class="min-w-0 flex-1">
							<span class="block truncate text-[15px] font-semibold">{e.description || catName(e)}</span>
							{@render plannedLabel(e)}
							<span class="block truncate text-sm text-muted"><span class="num">{e.when}</span> · {catName(e)}</span>
							{#if e.tags.length}<span class="mt-1 flex flex-wrap gap-1">{@render tagCell(e)}</span>{/if}
						</span>
						<span class="shrink-0 text-right">{@render amountCell(e)}</span>
					{/snippet}
					<li data-testid="movs-item">
						{#if openable(e)}<button type="button" class="flex w-full items-start gap-3 px-4 py-3 text-left hover:bg-surface2 focus-visible:ring-2 focus-visible:ring-acc" onclick={() => open(e)}>{@render body()}</button>
						{:else}<div class="flex items-start gap-3 px-4 py-3">{@render body()}</div>{/if}
					</li>
				{/each}
			</ul>
		</div>
		<div class="flex flex-col items-center justify-between gap-3 border-t border-line px-4 py-4 sm:flex-row">
			<p class="text-sm text-muted" aria-live="polite">{items.length < count ? t('graphs.showing', { n: String(items.length), m: String(count) }) : t('graphs.showing_all', { n: String(count) })}</p>
			{#if items.length < count}<button type="button" disabled={busy} class="inline-flex min-h-11 w-full items-center justify-center gap-2 rounded-lg border border-line px-4 text-sm font-semibold hover:bg-surface2 disabled:opacity-60 sm:w-auto" onclick={() => void load(true)} aria-busy={busy}><Busy busy={busy} label={t('common.loading')}><ChevronDown class="size-4" aria-hidden="true" />{t('graphs.load_more', { n: String(Math.min(PAGE, count - items.length)) })}</Busy></button>{/if}
		</div>
		<p class="sr-only" aria-live="polite">{t('graphs.sorted_by', { col: label(sort), dir: dirWord(dir) })}</p>
	{/if}
	{#if missingRate > 0 && !category && !tag}<p data-testid="movs-no-rate" class="border-t border-line px-4 py-3 text-sm text-muted">{missingRate === 1 ? t('resumen.no_rate_one') : t('resumen.no_rate_other', { n: String(missingRate) })}</p>{/if}
	</div>
</section>

{#if selected}
	<EntryForm kind={selected.kind === 'income' ? 'income' : 'expense'} entry={selected} onclose={() => (selected = null)} onsaved={onchanged} onattachments={() => {}} />
{/if}
{#if rule}
	<RuleDialog {rule} {categories} onclose={() => (rule = null)} onsaved={() => { rule = null; onchanged(); }} />
{/if}
