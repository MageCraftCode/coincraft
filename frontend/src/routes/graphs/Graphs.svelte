<script lang="ts">
	import Loader from '#lib/ui/Loader.svelte';
	import { Tag } from '@lucide/svelte';
	import { client, codeOf, ok, type Schemas } from '#lib/api.ts';
	import { iconFor } from '#lib/categoryIcons.ts';
	import { permille } from '#lib/entries.ts';
	import { sliceColors } from '#lib/palette.ts';
	import { errorText, i18n, t } from '#lib/i18n.svelte.ts';
	import { formatMoney } from '#lib/money.ts';
	import { period, rangeQuery } from '#lib/period.svelte.ts';
	import Donut from '#lib/ui/Donut.svelte';
	import MonthBars from '#lib/ui/MonthBars.svelte';
	import Shell from '#lib/ui/Shell.svelte';
	import Movements from './Movements.svelte';
	import TagBubbles from '#lib/ui/TagBubbles.svelte';

	let { kind }: { kind: 'expense' | 'income' } = $props();
	let graph = $state<Schemas['GraphsOut'] | null>(null),
		categories = $state<Schemas['CategoryOut'][]>([]),
		selected = $state<string | null>(null),
		selectedTag = $state<string | null>(null),
		version = $state(0),
		loading = $state(true),
		slow = $state(false),
		error = $state('');
	let latest = 0,
		shownRange = '',
		slowTimer: ReturnType<typeof setTimeout> | undefined;
	const expense = $derived(kind === 'expense');
	const NIL_ID = '00000000-0000-0000-0000-000000000000';
	const catById = $derived(new Map(categories.map((category) => [category.id, category])));
	const colors = $derived.by(() => {
		const slices = graph?.categories ?? [];
		const list = sliceColors(slices.map((c) => ({ id: c.id })));
		return new Map(slices.map((c, i) => [c.id ?? null, list[i]]));
	});
	const colorOf = (id: string | null | undefined) => colors.get(id ?? null) ?? sliceColors([{ id }])[0];
	// The backend's nil-id slice holds transfers counted through a switched-off account.
	const nameOf = (slice: Schemas['SliceOut'], tag = false) => (slice.id === NIL_ID ? t('graphs.transfers') : slice.id ? slice.name : t(tag ? 'graphs.no_tag' : 'entries.no_category'));
	const money = (amount: string) => formatMoney(amount, graph?.currency ?? 'CRC', i18n.lang);
	const selectedSlice = $derived(selected ? (graph?.categories.find((category) => category.id === selected) ?? null) : null);
	const detailName = $derived(selectedSlice ? nameOf(selectedSlice) : t('graphs.all_categories'));
	const color = $derived(selected ? colorOf(selected) : (expense ? '#f43f5e' : '#22c55e'));
	const countLabel = $derived(t(expense ? 'graphs.expenses' : 'graphs.incomes'));
	const average = $derived(graph ? divide(graph.total, graph.days) : '0.00');
	const donutLabel = $derived(t('graphs.categories'));
	const categoryTotal = $derived(sum(graph?.categories.map((category) => category.sum) ?? []));
	const arcs = $derived(
		(graph?.categories ?? []).reduce<{ category: Schemas['SliceOut']; len: number; off: number }[]>((all, category) => {
			const len = (2 * Math.PI * 80 * permille(category.sum, categoryTotal)) / 1000;
			return [...all, { category, len, off: all.length ? all[all.length - 1].off + all[all.length - 1].len : 0 }];
		}, [])
	);
	const rangeKey = $derived(JSON.stringify([period.month, period.from, period.to, period.excluded]));

	function sum(amounts: string[]): string {
		const cents = amounts.reduce((total, amount) => {
			const [whole, decimal = ''] = amount.split('.');
			return total + BigInt(whole + decimal.padEnd(2, '0').slice(0, 2));
		}, 0n);
		return `${cents / 100n}.${String(cents % 100n).padStart(2, '0')}`;
	}

	function divide(amount: string, days: number): string {
		const [whole, decimal = ''] = amount.split('.');
		const cents = BigInt(whole + decimal.padEnd(2, '0').slice(0, 2));
		const divisor = BigInt(Math.max(days, 1));
		const rounded = (cents + divisor / 2n) / divisor;
		return `${rounded / 100n}.${String(rounded % 100n).padStart(2, '0')}`;
	}
	async function load(category: string | null) {
		if (!period.month && !period.from) return;
		const mine = ++latest;
		loading = true;
		// The stale figures are hidden at once; the loader only appears after a delay so a fast response does not flash it.
		slow = false;
		clearTimeout(slowTimer);
		slowTimer = setTimeout(() => (slow = mine === latest), 200);
		try {
			const data = await ok(client.GET('/graphs', { params: { query: { kind, ...rangeQuery(), ...(category ? { category } : {}) } } }));
			if (mine !== latest) return;
			graph = data;
			error = '';
		} catch (err) {
			if (mine !== latest) return;
			error = errorText(codeOf(err));
		} finally {
			if (mine === latest) {
				loading = false;
				slow = false;
				clearTimeout(slowTimer);
			}
		}
	}
	function select(category: Schemas['SliceOut']) {
		if (!category.id) return;
		selected = selected === category.id ? null : category.id;
		selectedTag = null;
	}
	function reset() {
		selected = null;
		selectedTag = null;
	}
	const pickTag = (id: string) => (selectedTag = selectedTag === id ? null : id);
	// A tag belongs to the category it was picked under: select/reset drop it with the category
	// (one fetch), a new period drops it here.
	$effect(() => {
		void rangeKey;
		selectedTag = null;
	});
	const tagName = $derived(graph?.tags.find((x) => x.id === selectedTag)?.name ?? '');
	const changed = () => {
		version++;
		void load(selected);
	};
	$effect(() => {
		const currentRange = rangeKey;
		const category = selected;
		if (currentRange !== shownRange) {
			shownRange = currentRange;
			if (category) {
				selected = null;
				return;
			}
		}
		void load(category);
	});
	$effect(() => () => clearTimeout(slowTimer));
	$effect(() => {
		void ok(client.GET('/categories')).then((items) => (categories = items)).catch(() => (categories = []));
	});
</script>

<Shell title={t(expense ? 'nav.expense_graphs' : 'nav.income_graphs')} period>
	<div class="mx-auto max-w-5xl space-y-4 p-4 pb-24 lg:p-8">
		{#if error}
			<div><p role="alert" class="text-exp">{error}</p><button type="button" aria-busy={loading} class="mt-3 min-h-11 rounded-lg px-3 text-sm font-semibold text-acct hover:bg-surface2" onclick={() => void load(selected)}>{t('common.retry')}</button></div>
		{/if}
		{#if !graph}
			{#if !error || loading}<Loader size="lg" label={t('common.loading')} />{/if}
		{:else}
			<!-- invisible keeps the size, so nothing jumps while the previous figures are not shown as current -->
			<div class="relative" aria-busy={loading}>
			{#if slow}<div class="absolute inset-x-0 top-0 z-10 flex justify-center pt-10"><Loader label={t('common.loading')} /></div>{/if}
			<div class="space-y-4" class:invisible={loading} class:hidden={!!error && !loading}>
			<section aria-label={t('graphs.categories')} class="rounded-xl border border-line/60 bg-surface p-4">
				{#if graph.categories.length}
					<div class="flex flex-col gap-5 sm:flex-row sm:items-center">
						<div class="relative size-56 shrink-0" class:opacity-60={loading}>
							<Donut slices={graph.categories.map((category, index) => ({ sum: category.sum, color: colorOf(category.id) }))} total={categoryTotal} label={donutLabel}>
								<button type="button" aria-label={t('graphs.reset_category')} class="rounded-full focus-visible:ring-2 focus-visible:ring-acc" onclick={reset}><p class="num text-xl font-semibold">{money(graph.total)}</p><p class="text-xs text-muted">{graph.count} {countLabel}</p></button>
							</Donut>
							<svg viewBox="0 0 200 200" class="pointer-events-none absolute inset-0" aria-hidden="true">
								{#each arcs as arc, i (arc.category.id ?? 'none')}
									{#if arc.category.id}<!-- svelte-ignore a11y_click_events_have_key_events --><circle r="80" cx="100" cy="100" fill="none" stroke="var(--surface)" stroke-opacity={selected && arc.category.id !== selected ? '.65' : '0'} stroke-width="26" stroke-dasharray="{Math.max(arc.len - 2, 0)} {2 * Math.PI * 80 - arc.len + 2}" stroke-dashoffset={-arc.off} transform="rotate(-90 100 100)" class="pointer-events-auto cursor-pointer" role="presentation" tabindex="-1" onclick={() => select(arc.category)} />{/if}
								{/each}
							</svg>
						</div>
						<ul aria-label={t('graphs.categories')} class="min-w-0 flex-1 space-y-1.5 text-sm">
							{#each graph.categories as category, i (category.id ?? 'none')}
								<li><button type="button" disabled={!category.id} aria-pressed={!!selected && selected === category.id} class="flex w-full items-center gap-2 rounded px-1 py-1 text-left disabled:cursor-default disabled:opacity-80" class:font-semibold={!!selected && selected === category.id} class:text-muted={!!selected && selected !== category.id} onclick={() => select(category)}><span class="size-3 shrink-0 rounded-full" style="background:{colorOf(category.id)}"></span><span class="min-w-0 flex-1 truncate">{nameOf(category)}</span><span class="num shrink-0 text-muted">{Math.round(permille(category.sum, categoryTotal) / 10)} % · {money(category.sum)}</span></button></li>
							{/each}
						</ul>
					</div>
				{:else}<p class="text-muted">{t('graphs.empty')}</p>{/if}
			</section>

			{#if graph.categories.length}
				<div class="grid gap-4 lg:grid-cols-2">
					<section aria-label={t('graphs.detail')} class="rounded-xl border border-line/60 bg-surface p-4">
						<div class="mb-3 flex items-center gap-3"><span class="grid size-10 place-items-center rounded-full text-white" style="background:{color}">{#if selectedSlice}{@const Icon = iconFor(catById.get(selectedSlice.id!)?.icon)}<Icon class="size-5" aria-hidden="true" />{:else}<Tag class="size-5" aria-hidden="true" />{/if}</span><div><h2 class="font-semibold">{detailName}</h2><p class="text-xs text-muted">{t('graphs.change_hint')}</p></div></div>
						<dl class="grid grid-cols-2 gap-3"><div class="rounded-xl border border-line/60 p-3"><dt class="text-xs text-muted">{t('graphs.total')}</dt><dd data-testid="graph-total" class="num mt-0.5 text-lg font-semibold {expense ? 'text-exp' : 'text-inc'}">{money(graph.total)}</dd></div><div class="rounded-xl border border-line/60 p-3"><dt class="text-xs text-muted">{t('graphs.of_total')}</dt><dd class="num mt-0.5 text-lg font-semibold">{selectedSlice ? Math.round(permille(graph.total, categoryTotal) / 10) : 100} %</dd></div><div class="rounded-xl border border-line/60 p-3"><dt class="text-xs text-muted">{countLabel}</dt><dd class="num mt-0.5 text-lg font-semibold">{graph.count}</dd></div><div class="rounded-xl border border-line/60 p-3"><dt class="text-xs text-muted">{t('graphs.average')}</dt><dd class="num mt-0.5 text-lg font-semibold">{money(average)}</dd></div></dl>
					</section>
					<section aria-label={t('graphs.tags')} class="rounded-xl border border-line/60 bg-surface p-4"><h2 class="font-semibold">{t('graphs.tags_of', { name: detailName })}</h2><p class="mb-2 text-xs text-muted">{t('graphs.tags_caption')}</p><TagBubbles tags={graph.tags.map((tag) => ({ ...tag, name: nameOf(tag, true) }))} {color} label={t('graphs.tags')} {money} selected={selectedTag} onselect={pickTag} /></section>
				</div>
				<section aria-label={t('graphs.monthly')} class="rounded-xl border border-line/60 bg-surface p-4"><h2 class="mb-3 font-semibold">{t('graphs.monthly')}</h2><MonthBars months={graph.months} currency={graph.currency} lang={i18n.lang} {kind} label={t('graphs.monthly')} /></section>
			{/if}
			</div>
			</div>
			<Movements {kind} category={selected} tag={selectedTag} {categories} categoryName={detailName} {tagName} {version} missingRate={graph?.missing_rate ?? 0} onclearcategory={reset} oncleartag={() => (selectedTag = null)} onchanged={changed} />
		{/if}
	</div>
</Shell>
