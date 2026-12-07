<script lang="ts">
	import Busy from '#lib/ui/Busy.svelte';
	import { onMount, tick } from 'svelte';
	import { CalendarDays, ChevronLeft, ChevronRight, Download, FileDown, FileSpreadsheet, FileText, Hash, Info, Landmark, SlidersHorizontal, Tag, Trash2, X } from '@lucide/svelte';
	import { client, codeOf, ok, type Schemas } from '#lib/api.ts';
	import { localInputNow } from '#lib/date.ts';
	import { makeAndDownload } from '#lib/exports.ts';
	import { errorText, t } from '#lib/i18n.svelte.ts';
	import { me } from '#lib/me.svelte.ts';
	import { bounds, currentLabel, period, periodBounds, plannedQuery, pruneExcluded, setExcluded, toggleAccount } from '#lib/period.svelte.ts';
	import Shell from '#lib/ui/Shell.svelte';

	const KINDS = ['expense', 'income', 'transfer', 'adjustment'] as const;
	const kindKey = { expense: 'export.expenses', income: 'export.incomes', transfer: 'export.transfers', adjustment: 'export.adjustments' } as const;

	let format = $state<'csv' | 'xlsx'>('csv'),
		kinds = $state<string[]>(['expense', 'income', 'transfer']),
		attachments = $state(false),
		custom = $state(false),
		from = $state(''),
		to = $state(''),
		categoryIds = $state<string[]>([]),
		tagIds = $state<string[]>([]),
		categories = $state<Schemas['CategoryOut'][]>([]),
		tags = $state<Schemas['TagOut'][]>([]),
		list = $state<Schemas['ExportOut'][]>([]),
		busy = $state(false),
		error = $state(''),
		count = $state<number | null>(null),
		accounts = $state<Schemas['AccountOut'][]>([]),
		pane = $state<'accounts' | 'cat_expense' | 'cat_income' | 'tags' | null>(null),
		sheet = $state(false),
		opener: HTMLElement | null = null,
		dialog = $state<HTMLDivElement>(),
		closeBtn = $state<HTMLButtonElement>();

	// Exports use inclusive bounds. Before the header initializes, use the current financial month.
	const exportBounds = () => {
		const { from, to } = period.month || period.from ? bounds() : periodBounds(currentLabel(me.timezone, me.monthStartDay), me.monthStartDay);
		return { from, to: new Date(Date.parse(`${to}T00:00:00Z`) - 864e5).toISOString().slice(0, 10) };
	};
	const range = $derived(custom ? { from, to } : exportBounds());
	const rangeBad = $derived(custom && (!from || !to || from > to));
	const canGenerate = $derived(kinds.length > 0 && !rangeBad && !busy);
	const live = $derived({ categories: categories.filter((c) => !c.archived), tags: tags.filter((x) => !x.archived) });
	const liveAccounts = $derived(accounts.filter((a) => !a.archived));
	const chosen = (all: { id: string; name: string }[], ids: string[]) => all.filter((x) => ids.includes(x.id)).map((x) => x.name);
	const chips = $derived([
		period.excluded.length ? t('export.n_accounts', { n: String(liveAccounts.length - period.excluded.length) }) : t('panel.all_accounts'),
		...(categoryIds.length ? chosen(live.categories, categoryIds) : [t('export.all_categories')]),
		...(tagIds.length ? chosen(live.tags, tagIds) : [t('export.all_tags')])
	]);
	// Backend timestamps are UTC: shown in the user's zone as dd/MM/yy HH:mm, never the browser's.
	const when = (iso: string) => {
		const l = localInputNow(me.timezone, new Date(iso));
		return `${l.slice(8, 10)}/${l.slice(5, 7)}/${l.slice(2, 4)} ${l.slice(11)}`;
	};
	const dmy = (d: string) => `${d.slice(8)}/${d.slice(5, 7)}/${d.slice(2, 4)}`;
	const kb = (bytes: number) => `${Math.max(1, Math.round(bytes / 1024))} KB`;
	const fileUrl = (id: string) => `/api/exports/${id}/file`;

	onMount(() => {
		const m = exportBounds();
		from = m.from;
		to = m.to;
		ok(client.GET('/exports')).then((r) => (list = r)).catch((e) => (error = errorText(codeOf(e))));
		ok(client.GET('/categories')).then((r) => (categories = r)).catch(() => {});
		ok(client.GET('/accounts')).then((r) => { accounts = r; pruneExcluded(r.filter((a) => !a.archived).map((a) => a.id)); }).catch(() => {});
		ok(client.GET('/tags')).then((r) => (tags = r)).catch(() => {});
	});

	async function generate() {
		if (!canGenerate) return;
		busy = true;
		error = '';
		count = null;
		try {
			const made = await makeAndDownload({ format, kinds, attachments, ...range, ...plannedQuery(), exclude: period.excluded, categories: categoryIds, tags: tagIds });
			list = [made, ...list];
			count = made.count;
		} catch (e) {
			error = errorText(codeOf(e));
		} finally {
			busy = false;
		}
	}
	async function remove(file: Schemas['ExportOut']) {
		if (!confirm(t('export.delete_confirm'))) return;
		try {
			await ok(client.DELETE('/exports/{id}', { params: { path: { id: file.id } } }));
			list = list.filter((f) => f.id !== file.id);
		} catch (e) {
			error = errorText(codeOf(e));
		}
	}
	function reset() {
		categoryIds = [];
		tagIds = [];
		setExcluded([]);
	}
	// Switching panes removes the focused button: move focus to its counterpart so keyboard users and the sheet's trap keep their place.
	async function go(e: MouseEvent, next: typeof pane) {
		const root = (e.currentTarget as HTMLElement).closest('[data-pane-root]')!;
		const from = pane;
		pane = next;
		await tick();
		root.querySelector<HTMLElement>(next ? '[data-back]' : `[data-row="${from}"]`)?.focus();
	}
	const catsOf = (kind: string) => live.categories.filter((c) => c.kind === kind);
	const count_ = (n: number, total: number) => (n === total ? t('export.all') : t('export.n_selected', { n: String(n) }));
	const rows = $derived([
		{ id: 'accounts' as const, Icon: Landmark, label: t('export.accounts'), value: count_(liveAccounts.length - period.excluded.length, liveAccounts.length) },
		{ id: 'cat_expense' as const, Icon: Tag, label: t('export.cat_expense'), value: count_(catsOf('expense').filter((c) => categoryIds.includes(c.id)).length, 0) },
		{ id: 'cat_income' as const, Icon: Tag, label: t('export.cat_income'), value: count_(catsOf('income').filter((c) => categoryIds.includes(c.id)).length, 0) },
		{ id: 'tags' as const, Icon: Hash, label: t('export.tags'), value: count_(tagIds.length, 0) }
	]);
	const toggle = (ids: string[], id: string, on: boolean) => (on ? [...ids, id] : ids.filter((x) => x !== id));
	async function openSheet(e: MouseEvent) {
		opener = e.currentTarget as HTMLElement;
		pane = null;
		sheet = true;
		await tick();
		closeBtn?.focus();
	}
	function closeSheet() {
		sheet = false;
		opener?.focus();
	}
	function sheetKeys(e: KeyboardEvent) {
		if (!sheet) return;
		if (e.key === 'Escape') return closeSheet();
		if (e.key !== 'Tab' || !dialog) return;
		const f = [...dialog.querySelectorAll<HTMLElement>('button:not(:disabled), input:not(:disabled)')];
		const i = f.indexOf(document.activeElement as HTMLElement);
		if (e.shiftKey && i <= 0) (e.preventDefault(), f.at(-1)?.focus());
		else if (!e.shiftKey && i === f.length - 1) (e.preventDefault(), f[0]?.focus());
	}
	const card = 'rounded-xl border border-line/60 bg-surface p-4 lg:p-5';
</script>

{#snippet pickers()}
	<div class="space-y-2 p-5" data-pane-root>
		{#if pane}
			{@const row = rows.find((r) => r.id === pane)!}
			<button type="button" data-back class="mb-2 inline-flex min-h-11 items-center gap-1 text-sm font-semibold text-acct" onclick={(e) => go(e, null)}><ChevronLeft class="size-4" aria-hidden="true" />{t('export.back')}</button>
			<fieldset>
				<legend class="mb-1 font-semibold">{row.label}</legend>
				{#if pane === 'accounts'}
					{#each liveAccounts as a (a.id)}
						<label class="flex min-h-11 items-center gap-3 text-[15px]"><input class="size-5 accent-acct" type="checkbox" checked={!period.excluded.includes(a.id)} onchange={() => toggleAccount(a.id)} /><span class="min-w-0 truncate">{a.name}</span></label>
					{/each}
				{:else if pane === 'tags'}
					{#each live.tags as x (x.id)}
						<label class="flex min-h-11 items-center gap-3 text-[15px]"><input class="size-5 accent-acct" type="checkbox" checked={tagIds.includes(x.id)} onchange={(e) => (tagIds = toggle(tagIds, x.id, e.currentTarget.checked))} /><span class="min-w-0 truncate">{x.name}</span></label>
					{/each}
				{:else}
					{#each catsOf(pane === 'cat_expense' ? 'expense' : 'income') as c (c.id)}
						<label class="flex min-h-11 items-center gap-3 text-[15px]"><input class="size-5 accent-acct" type="checkbox" checked={categoryIds.includes(c.id)} onchange={(e) => (categoryIds = toggle(categoryIds, c.id, e.currentTarget.checked))} /><span class="min-w-0 truncate">{c.name}</span></label>
					{/each}
				{/if}
			</fieldset>
		{:else}
			<p class="pb-2 text-center text-sm text-muted">{t('export.pick_hint')}</p>
			{#each rows as row (row.id)}
				<button type="button" data-row={row.id} class="flex min-h-12 w-full items-center gap-3 rounded-xl border border-line/60 bg-surface px-3 text-left" onclick={(e) => go(e, row.id)}>
					<row.Icon class="size-5 text-muted" aria-hidden="true" /><span class="flex-1 text-sm">{row.label}</span><span class="text-xs text-muted">{row.value}</span><ChevronRight class="size-4 text-muted" aria-hidden="true" />
				</button>
			{/each}
			<button type="button" class="min-h-11 w-full pt-3 text-sm font-semibold text-acct" onclick={reset}>{t('export.reset')}</button>
		{/if}
	</div>
{/snippet}

<Shell title={t('nav.export')}>
	<div class="max-w-2xl space-y-5 p-4 pb-24 lg:p-8">
		<section class={card} aria-labelledby="fmt">
			<h2 id="fmt" class="mb-3 font-semibold">{t('export.format')}</h2>
			<div role="radiogroup" aria-labelledby="fmt" class="flex gap-3">
				{#each [{ id: 'csv', Icon: FileText, name: 'CSV', sub: t('export.csv_sub') }, { id: 'xlsx', Icon: FileSpreadsheet, name: 'Excel', sub: t('export.xlsx_sub') }] as tile (tile.id)}
					<label class="flex flex-1 cursor-pointer flex-col items-center gap-2 rounded-xl border-2 p-4 text-center has-[:focus-visible]:ring-2 has-[:focus-visible]:ring-acc {format === tile.id ? 'border-acc bg-acc/10' : 'border-line bg-surface'}">
						<input class="sr-only" type="radio" name="format" value={tile.id} bind:group={format} />
						<tile.Icon class="size-8 {format === tile.id ? 'text-acct' : 'text-muted'}" aria-hidden="true" />
						<span class="font-semibold">{tile.name}</span>
						<span class="text-xs text-muted">{tile.sub}</span>
					</label>
				{/each}
			</div>
		</section>

		<section class={card} aria-labelledby="inc">
			<h2 id="inc" class="mb-1 font-semibold">{t('export.include')}</h2>
			<div class="grid gap-x-6 sm:grid-cols-2">
				{#each KINDS as k (k)}
					<label class="flex min-h-11 items-center gap-3 text-[15px]"><input class="size-5 accent-acct" type="checkbox" value={k} bind:group={kinds} />{t(kindKey[k])}</label>
				{/each}
				<label class="flex min-h-11 items-center gap-3 text-[15px]"><input class="size-5 accent-acct" type="checkbox" bind:checked={attachments} />{t('export.attachments')}</label>
			</div>
			{#if !kinds.length}<p role="alert" class="mt-1 text-sm text-exp">{t('export.no_kind')}</p>{/if}
		</section>

		<section class={card} aria-labelledby="per">
			<h2 id="per" class="mb-3 font-semibold">{t('export.period')}</h2>
			<div class="mb-3 flex rounded-lg bg-surface2 p-1 text-sm font-medium">
				{#each [false, true] as on (on)}
					<button type="button" aria-pressed={custom === on} class="grid min-h-9 flex-1 place-items-center rounded-md {custom === on ? 'bg-surface font-semibold shadow-sm' : 'text-muted'}" onclick={() => (custom = on)}>{t(on ? 'export.custom' : 'export.selected_period')}</button>
				{/each}
			</div>
			{#if custom}
				<div class="flex gap-3 text-sm">
					<label class="flex flex-1 flex-col gap-1.5 text-xs text-muted">{t('export.from')}<input class="num min-h-11 rounded-lg border border-line bg-surface2 px-3 text-sm text-ink" type="date" bind:value={from} /></label>
					<label class="flex flex-1 flex-col gap-1.5 text-xs text-muted">{t('export.to')}<input class="num min-h-11 rounded-lg border border-line bg-surface2 px-3 text-sm text-ink" type="date" bind:value={to} /></label>
				</div>
				{#if from && to && from > to}<p role="alert" class="mt-2 text-sm text-exp">{t('export.range_order')}</p>{/if}
			{:else}
				<p class="num flex items-center gap-2 text-sm text-muted"><CalendarDays class="size-4" aria-hidden="true" />{dmy(range.from)} – {dmy(range.to)}</p>
			{/if}
		</section>

		<section class="{card} lg:hidden" aria-labelledby="flt">
			<h2 id="flt" class="mb-2 font-semibold">{t('export.filter')}</h2>
			<div class="flex flex-wrap gap-2 text-sm">
				{#each chips as chip, i (i)}<span class="inline-flex min-h-8 items-center rounded-full bg-surface2 px-3">{chip}</span>{/each}
			</div>
			<button type="button" class="mt-3 inline-flex min-h-11 items-center gap-2 rounded-lg text-sm font-semibold text-acct" onclick={openSheet}><SlidersHorizontal class="size-4" aria-hidden="true" />{t('export.pick')}</button>
		</section>

		<p class="flex items-start gap-2 text-xs text-muted"><Info class="mt-px size-4 shrink-0" aria-hidden="true" />{t('export.info', { tz: me.timezone })}</p>

		<button type="button" class="inline-flex min-h-11 w-full items-center justify-center gap-2 rounded-lg bg-acc px-4 text-sm font-semibold text-white disabled:opacity-50 sm:w-auto" disabled={!canGenerate} aria-busy={busy} onclick={generate}><Busy {busy} label={t('export.generating')}><FileDown class="size-4" aria-hidden="true" />{t('export.generate')}</Busy></button>
		{#if error}<p role="alert" class="text-exp">{error}</p>{/if}
		{#if count !== null}<p role="status" class="text-sm text-muted">{t(count === 1 ? 'export.done_one' : 'export.done', { count: String(count) })}</p>{/if}

		<section aria-labelledby="gen">
			<h2 id="gen" class="mb-2 font-semibold">{t('export.files')} <span class="text-xs font-normal text-muted">{t('export.keep')}</span></h2>
			{#if list.length}
				<ul class="divide-y divide-line/60 rounded-xl border border-line/60 bg-surface">
					{#each list as file (file.id)}
						<li class="flex min-h-14 items-center gap-3 px-4">
							<span class="text-muted"><FileText class="size-5" aria-hidden="true" /></span>
							<div class="min-w-0 flex-1">
								<p class="truncate text-sm font-medium">{file.filename}</p>
								<p class="num text-xs text-muted">{kb(file.size)} · {when(file.created_at)}</p>
							</div>
							<a class="grid size-11 place-items-center rounded-lg text-acct" href={fileUrl(file.id)} download={file.filename} aria-label={t('export.download', { name: file.filename })}><Download class="size-5" aria-hidden="true" /></a>
							<button type="button" class="grid size-11 place-items-center rounded-lg text-exp" aria-label={t('export.delete', { name: file.filename })} onclick={() => remove(file)}><Trash2 class="size-5" aria-hidden="true" /></button>
						</li>
					{/each}
				</ul>
			{:else}
				<p class="rounded-xl border border-line/60 bg-surface p-4 text-sm text-muted">{t('export.no_files')}</p>
			{/if}
		</section>
	</div>

	{#snippet right()}{@render pickers()}{/snippet}
</Shell>

<svelte:window onkeydown={sheetKeys} />
{#if sheet}
	<div class="fixed inset-0 z-50 flex items-end lg:hidden" role="presentation">
		<button type="button" tabindex="-1" aria-hidden="true" class="absolute inset-0 bg-scrim" onclick={closeSheet}></button>
		<div bind:this={dialog} role="dialog" aria-modal="true" aria-label={t('export.pick')} tabindex="-1" class="relative max-h-[85dvh] w-full overflow-y-auto rounded-t-2xl bg-bg">
			<div class="flex justify-end"><button bind:this={closeBtn} type="button" class="grid size-11 place-items-center text-muted" aria-label={t('export.close')} onclick={closeSheet}><X class="size-5" aria-hidden="true" /></button></div>
			{@render pickers()}
		</div>
	</div>
{/if}
