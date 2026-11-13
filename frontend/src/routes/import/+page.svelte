<script lang="ts">
	import Shell from '#lib/ui/Shell.svelte';
	import { Check, CircleCheck, Download, KeyRound, TriangleAlert } from '@lucide/svelte';
	import Loader from '#lib/ui/Loader.svelte';
	import Busy from '#lib/ui/Busy.svelte';
	import { client, codeOf, ok, type Schemas } from '#lib/api.ts';
	import { errorText, i18n, setLang, t, type Key } from '#lib/i18n.svelte.ts';
	import { formatMoney } from '#lib/money.ts';

	// The API types counts/report as free-form JSON; these are the shapes the importer writes.
	type Row = { account_id: string | null; name: string; currency?: string; source: string | number | null; local?: string | number; diff?: string; unexplained?: number; local_added?: number; ok: boolean; reason?: string };
	type Report = {
		main: string;
		ok: boolean;
		balances: Row[];
		entry_counts: Row[];
		months: { checked: number; mismatches: { month: string; name: string; kind: string; source: string; local: string }[]; mismatches_total: number };
		skipped: Record<string, number>;
		unpaired: number;
		gone_at_source: number;
		not_fetched: number;
		budgets_unavailable?: boolean;
		skipped_items?: { kind: 'budget' | 'rule'; source_id: string; name: string; reason: string }[];
	};
	type Counts = Record<string, Record<string, number> | undefined>;
	const KINDS = ['accounts', 'categories', 'tags', 'entries', 'budgets', 'rules'] as const;
	const GROUPS = ['expense', 'income'] as const;

	let provider = $state<Schemas['ProviderOut']>(),
		tokenSet = $state<boolean | null>(null),
		preview = $state<Schemas['PreviewOut'] | null>(null),
		latest = $state<Schemas['ImportRunOut'] | null>(null),
		merges = $state<Record<string, string>>({}),
		// Action errors (check/start) and poll errors are separate: a good poll must never clear the user's error.
		error = $state(''),
		pollError = $state(''),
		busy = $state(false),
		starting = $state(false);

	const running = $derived(latest?.status === 'running');
	const counts = $derived((latest?.counts ?? {}) as Counts);
	const report = $derived((latest?.report ?? null) as Report | null);
	// A category that others merge into must stay a target, so it cannot itself be merged away.
	const targets = $derived(new Set(Object.values(merges).filter(Boolean)));
	const stageText = (stage: string) => (['accounts', 'categories', 'tags', 'entries', 'budgets', 'report'].includes(stage) ? t(`import.stage.${stage}` as Key) : stage);

	$effect(() => {
		void load();
	});
	// Poll the latest run every 2 s while it runs.
	// Each poll waits for the previous one, so a slow API never gets overlapping requests.
	$effect(() => {
		if (!running) return;
		let stopped = false,
			timer: ReturnType<typeof setTimeout>;
		const tick = async () => {
			await refreshLatest();
			if (!stopped) timer = setTimeout(tick, 2000);
		};
		timer = setTimeout(tick, 2000);
		return () => {
			stopped = true;
			clearTimeout(timer);
		};
	});

	async function refreshLatest() {
		try {
			latest = await ok(client.GET('/import/runs/latest'));
			pollError = '';
		} catch (err) {
			if (codeOf(err) !== 'not_found') pollError = errorText(codeOf(err));
			else {
				latest = null;
				pollError = '';
			}
		}
	}

	async function load() {
		try {
			const me = await ok(client.GET('/me'));
			setLang(me.language);
			provider = (await ok(client.GET('/import/providers')))[0];
			tokenSet = (await ok(client.GET('/me/secrets'))).some((s) => s.kind === provider?.secret_kind);
			await refreshLatest();
		} catch (err) {
			error = errorText(codeOf(err));
		}
	}

	async function check() {
		error = '';
		busy = true;
		try {
			const p = await ok(client.GET('/import/preview'));
			// Preselect earlier merges; a category is either a target or merged away, never both.
			const next: Record<string, string> = {};
			for (const c of p.categories) {
				const to = c.merged_into;
				if (to && !Object.values(next).includes(c.source_id) && !next[to]) next[c.source_id] = to;
			}
			merges = next;
			preview = p;
		} catch (err) {
			error = errorText(codeOf(err));
		} finally {
			busy = false;
		}
	}

	async function start() {
		error = '';
		busy = starting = true;
		try {
			const body = { merges: Object.entries(merges).filter(([, into]) => into).map(([from, into]) => ({ from, into })) };
			await ok(client.POST('/import/runs', { body }));
			await refreshLatest();
		} catch (err) {
			error = errorText(codeOf(err));
			if (codeOf(err) === 'import_token_rejected') await refreshLatest();
		} finally {
			busy = starting = false;
		}
	}

	const cell = (c: Counts, kind: string, key: string) => (kind === 'entries' && key === 'skipped' ? (c.entries?.skipped_deleted ?? 0) + (c.entries?.skipped_split ?? 0) : (c[kind]?.[key] ?? 0));
	// Balances are in each account's own currency; monthly totals are in the main one.
	const money = (v: string | number | null | undefined, currency = report?.main) => (v === null || v === undefined || !currency ? '' : formatMoney(String(v), currency, i18n.lang));
	const short = (s: string) => (s.length > 40 ? `${s.slice(0, 39)}…` : s);
	const wrap = '[overflow-wrap:anywhere]';
	const REASONS = ['not_imported', 'no_source_balance', 'deleted', 'unsupported_type', 'not_monthly', 'tag_based', 'multi_category', 'no_category', 'other_currency', 'bad_limit', 'bad_date', 'bad_name', 'category_not_imported', 'account_not_imported', 'deleted_locally', 'unsupported_frequency', 'transfer', 'limited_count', 'bad_interval', 'currency_mismatch', 'bad_amount', 'reconciliation'];
	const reasonText = (r: string) => (REASONS.includes(r) ? t(`import.reason.${r}` as Key) : r);
	const link = 'font-medium text-acct underline underline-offset-2';
	const card = 'rounded-xl border border-line/60 bg-surface p-4';
	const btn = 'inline-flex min-h-11 items-center justify-center gap-2 rounded-lg border border-line px-4 text-sm font-semibold disabled:opacity-50';
	const th = 'border-b border-line p-2 text-left font-semibold';
	const td = 'border-b border-line p-2';
	// Stepper: where the import is now (accounts … entries); all done once the report is in.
	const STEPS = ['accounts', 'categories', 'tags', 'entries', 'budgets'] as const;
	const step = $derived(running ? Math.max(0, STEPS.indexOf(latest!.stage as (typeof STEPS)[number])) : latest?.status === 'done' ? STEPS.length : preview ? 1 : 0);
</script>

{#snippet counted(rows: Row[], cols: [string, (r: Row) => string][])}
	<div class="overflow-x-auto">
		<table class="w-full min-w-max text-sm">
			<thead><tr><th class={th} scope="col">{t('import.col.account')}</th>{#each cols as [label] (label)}<th class={th} scope="col">{label}</th>{/each}</tr></thead>
			<tbody>
				{#each rows as r, i (i)}
					<tr><th class="{td} text-left font-normal" scope="row">{r.name}</th>{#each cols as [label, f] (label)}<td class={td}>{f(r)}</td>{/each}</tr>
				{/each}
			</tbody>
		</table>
	</div>
{/snippet}

<Shell title={t('import.title')}>
<div class="mx-auto flex max-w-3xl flex-col gap-4 p-4 pb-24 lg:p-8">
	{#if error}<p role="alert" class="text-exp">{error}</p>{/if}
	{#if pollError}<p role="alert" class="text-exp">{pollError}</p>{/if}

	<h2 class="text-lg font-semibold">{t('import.from', { name: provider?.name ?? '' })}</h2>
	<section class="{card} flex flex-col justify-between gap-3 sm:flex-row sm:items-center" aria-labelledby="import-token">
		<div>
			<h3 id="import-token" class="font-semibold">{t('import.token', { name: provider?.name ?? '' })}</h3>
			{#if tokenSet === null}<Loader label={t('common.loading')} />
			{:else if tokenSet}<p class="mt-1 flex flex-wrap items-center gap-2 text-sm text-inc"><CircleCheck aria-hidden="true" size={16} />{t('import.token_set')} <a class={link} href="/settings?tab=import">{t('import.replace_link')}</a></p>
			{:else}<p class="mt-1 flex flex-wrap items-center gap-2 text-sm"><KeyRound aria-hidden="true" size={16} />{t('import.token_missing')} <a class={link} href="/settings?tab=import">{t('import.token_link')}</a></p>{/if}
		</div>
		{#if tokenSet}<button class={btn} disabled={busy || running} aria-busy={busy && !starting} onclick={check}><Busy busy={busy && !starting} label={t('common.working')}><Download aria-hidden="true" size={16} />{t('import.check')}</Busy></button>{/if}
	</section>

	{#if tokenSet}
		<ol class="flex gap-2 overflow-x-auto text-sm" aria-label={t('import.counts')}>
			{#each STEPS as k, i (k)}
				<li aria-current={i === step ? 'step' : undefined} class="inline-flex min-h-9 shrink-0 items-center gap-2 rounded-full px-3 {i < step ? 'bg-incf/15 text-inc' : i === step ? 'bg-acc font-semibold text-white' : 'bg-surface2 text-muted'}">
					{#if i < step}<Check class="size-4" aria-hidden="true" />{:else}<span class="num text-xs">{i + 1}</span>{/if}{t(`import.kind.${k}` as Key)}
				</li>
			{/each}
		</ol>
	{/if}

	<!-- Once a run is going or done the mapping form is moot (the report takes its place); a failed or paused run keeps it for a retry. -->
	{#if preview && !running && latest?.status !== 'done'}
		<section class="{card} flex flex-col gap-2" aria-labelledby="import-accounts">
			<h2 id="import-accounts" class="font-semibold">{t('import.accounts_found', { n: String(preview.accounts.length) })}</h2>
			<ul>
				{#each preview.accounts as a (a.source_id)}
					<li class="flex flex-wrap justify-between gap-2 border-b border-line py-2"><span class="min-w-0 {wrap}">{a.name} · {a.currency}</span><span class="inline-flex items-center gap-1 text-sm {a.supported ? 'text-muted' : 'text-amber-500'}">{#if !a.supported}<TriangleAlert aria-hidden="true" size={16} />{t('import.accounts_unsupported')}{:else if a.imported}{t('import.accounts_done')}{:else}{t('import.accounts_ready')}{/if}</span></li>
				{/each}
			</ul>
		</section>
		<section class="{card} flex flex-col gap-4" aria-labelledby="import-categories">
			<h2 id="import-categories" class="font-semibold">{t('import.categories')} · {t('import.tags', { n: String(preview.tags) })}</h2>
			{#each GROUPS as kind (kind)}
				{@const cats = preview.categories.filter((c) => c.kind === kind)}
				{#if cats.length}
					<fieldset class="flex flex-col gap-1"><legend class="font-medium">{t(`import.kind.${kind}` as Key)}</legend>
						{#each cats as c (c.source_id)}
							<label class="flex flex-col gap-1 border-b border-line py-2 sm:flex-row sm:items-center sm:justify-between"><span class="min-w-0 {wrap}">{c.name}</span>
								<select class="min-h-11 w-full min-w-0 max-w-full rounded-lg border border-line bg-surface2 px-3 text-sm sm:w-72" aria-label={t('import.merge_for', { name: c.name })} disabled={targets.has(c.source_id)} bind:value={merges[c.source_id]}>
									<option value="">{t('import.keep')}</option>
									{#each cats.filter((d) => d.source_id !== c.source_id && !merges[d.source_id]) as d (d.source_id)}<option value={d.source_id}>{t('import.merge_into', { name: short(d.name) })}</option>{/each}
								</select>
							</label>
						{/each}
					</fieldset>
				{/if}
			{/each}
		</section>
	{/if}

	{#if tokenSet && (preview || latest)}
		<div class="flex flex-col gap-1">
			<div>
				<button class="{btn} border-transparent bg-acc text-white" disabled={busy || running} aria-busy={starting || running} onclick={start}><Busy busy={starting || running} label={t('common.working')}>{latest && !running ? t('import.again') : t('import.start')}</Busy></button>
			</div>
			<p class="text-sm text-muted">{t('import.rerun_note')}</p>
		</div>
	{/if}

	{#if latest}
		<section class="{card} flex flex-col gap-3" aria-labelledby="import-progress">
			<h2 id="import-progress" class="font-semibold">{t('import.counts')}</h2>
			{#if running}<Loader label={t('import.running', { stage: stageText(latest.stage) })} />{/if}
			<div class="overflow-x-auto">
				<table class="w-full min-w-max text-sm">
					<caption class="sr-only">{t('import.counts')}</caption>
					<thead><tr><th class={th} scope="col">{t('import.col.kind')}</th>{#each ['created', 'updated', 'unchanged', 'skipped'] as k (k)}<th class={th} scope="col">{t(`import.col.${k}` as Key)}</th>{/each}</tr></thead>
					<tbody>
						{#each KINDS as kind (kind)}
							<tr><th class="{td} text-left font-normal" scope="row">{t(`import.kind.${kind}` as Key)}</th>{#each ['created', 'updated', 'unchanged', 'skipped'] as k (k)}<td class={td}>{cell(counts, kind, k)}</td>{/each}</tr>
						{/each}
					</tbody>
				</table>
			</div>

			{#if latest.status === 'paused'}
				<p role="alert" class="flex items-center gap-2 text-ink"><TriangleAlert aria-hidden="true" size={18} />{t('import.paused')} <a class={link} href="/settings?tab=import">{t('nav.settings')}</a></p>
			{:else if latest.status === 'failed'}
				<p role="alert" class="flex items-center gap-2 text-exp"><TriangleAlert aria-hidden="true" size={18} />{t('import.failed', { error: errorText(latest.error ?? 'internal') })}</p>
			{:else if report}
				{#if report.ok}
					<p class="flex items-center gap-2 font-semibold text-inc"><CircleCheck aria-hidden="true" size={18} />{t('import.ok')}</p>
				{:else}
					<p role="alert" class="flex items-center gap-2 font-semibold text-exp"><TriangleAlert aria-hidden="true" size={18} />{t('import.mismatch')}</p>
				{/if}
				{#if report.balances.some((r) => !r.ok)}
					<h3 class="font-medium">{t('import.balances')}</h3>
					{@render counted(report.balances.filter((r) => !r.ok), [[t('import.col.source'), (r) => money(r.source, r.currency)], [t('import.col.local'), (r) => money(r.local, r.currency)], [t('import.col.diff'), (r) => (r.reason ? reasonText(r.reason) : money(r.diff, r.currency))]])}
				{/if}
				{#if report.entry_counts.some((r) => !r.ok)}
					<h3 class="font-medium">{t('import.entry_counts')}</h3>
					{@render counted(report.entry_counts.filter((r) => !r.ok), [[t('import.col.source'), (r) => String(r.source ?? '')], [t('import.col.local'), (r) => String(r.local ?? '')], [t('import.col.unexplained'), (r) => String(r.unexplained ?? 0)], [t('import.col.added'), (r) => String(r.local_added ?? 0)]])}
				{/if}
				{#if report.months.mismatches.length}
					<h3 class="font-medium">{t('import.months')}</h3>
					<div class="overflow-x-auto">
						<table class="w-full min-w-max text-sm">
							<thead><tr>{#each ['month', 'category', 'source', 'local'] as k (k)}<th class={th} scope="col">{t(`import.col.${k}` as Key)}</th>{/each}</tr></thead>
							<tbody>
								{#each report.months.mismatches as m, i (i)}<tr><td class={td}>{m.month}</td><td class={td}>{m.name}</td><td class={td}>{money(m.source)}</td><td class={td}>{money(m.local)}</td></tr>{/each}
							</tbody>
						</table>
					</div>
					{#if report.months.mismatches_total > report.months.mismatches.length}<p class="text-sm">{t('import.months_more', { n: String(report.months.mismatches_total) })}</p>{/if}
				{/if}
				{#if report.budgets_unavailable}<p role="status" class="flex items-center gap-2 text-sm"><TriangleAlert aria-hidden="true" size={16} />{t('import.reason.budgets_unavailable')}</p>{/if}
				{#if report.skipped_items?.length}
					<h3 class="font-medium">{t('import.skipped_items')}</h3>
					<div class="overflow-x-auto">
						<table class="w-full min-w-max text-sm">
							<thead><tr>{#each ['item', 'reason'] as k (k)}<th class={th} scope="col">{t(`import.col.${k}` as Key)}</th>{/each}</tr></thead>
							<tbody>
								{#each report.skipped_items as it, i (i)}<tr><td class={td}>{t(`import.item.${it.kind}` as Key)}: {it.name || it.source_id}</td><td class={td}>{reasonText(it.reason)}</td></tr>{/each}
							</tbody>
						</table>
					</div>
				{/if}
				<h3 class="font-medium">{t('import.info')}</h3>
				<ul class="list-disc pl-5 text-sm">
					<li>{t('import.info.months', { n: String(report.months.checked) })}</li>
					{#if Object.keys(report.skipped ?? {}).length}<li>{t('import.info.skipped', { codes: Object.entries(report.skipped ?? {}).map(([k, n]) => `${k} ${n}`).join(', ') })}</li>{/if}
					<li>{t('import.info.unpaired', { n: String(report.unpaired ?? 0) })}</li>
					<li>{t('import.info.gone', { n: String(report.gone_at_source ?? 0) })}</li>
					<li>{t('import.info.not_fetched', { n: String(report.not_fetched ?? 0) })}</li>
				</ul>
			{/if}
		</section>
	{/if}
</div>
</Shell>
