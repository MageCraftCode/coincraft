<script lang="ts">
	import { ChevronDown, Info, Landmark, Layers, Lock, RotateCcw, Search, Sparkles } from '@lucide/svelte';
	import { client, codeOf, ok, type Schemas } from '#lib/api.ts';
	import { errorText, t, type Key } from '#lib/i18n.svelte.ts';

	let { categories }: { categories: Schemas['CategoryOut'][] } = $props();
	type Rule = Schemas['TemplateRuleOut'];
	const BANKS = ['BAC', 'Promerica', 'DAVIbank'];
	const TONE: Record<string, string> = { expense: 'bg-exp/10 text-exp', income: 'bg-incf/15 text-inc', refund: 'bg-incf/15 text-inc', transfer: 'bg-budf/15 text-bud', ignore: 'bg-surface2 text-muted' };
	const badge = 'inline-flex items-center whitespace-nowrap rounded-full px-2 py-0.5 text-xs font-semibold';
	const card = 'rounded-xl border border-line/60 bg-surface p-4 lg:p-6';
	const field = 'min-h-11 w-full appearance-none rounded-lg border bg-surface2 px-3 pr-9 text-sm';

	let rules = $state<Rule[]>([]),
		patterns = $state<Schemas['PatternOut'][]>([]),
		error = $state(''),
		search = $state(''),
		chip = $state('all');

	async function load() {
		try {
			[rules, patterns] = await Promise.all([ok(client.GET('/bank-import/template-rules')), ok(client.GET('/bank-import/patterns'))]);
		} catch (err) {
			error = errorText(codeOf(err));
		}
	}
	$effect(() => {
		void load();
	});

	const name = (r: Rule) => t(`rules.r.${r.id}.n` as Key);
	const what = (r: Rule) => t(`rules.r.${r.id}.d` as Key);
	const why = (r: Rule) => t(`rules.r.${r.id}.w` as Key);
	const outName = (o: string) => t(`rules.out.${o}` as Key);
	const modified = (r: Rule) => !!r.default_category_id || r.ignore_to_review;
	const text = (r: Rule) => `${name(r)} ${what(r)} ${r.outcomes.map(outName).join(' ')}`.toLowerCase();
	const shown = (r: Rule) => (!search.trim() || text(r).includes(search.trim().toLowerCase())) && (chip === 'all' || chip === 'mod' ? chip === 'all' || modified(r) : chip === 'ignore' ? r.outcomes.includes('ignore') : r.bank === chip);
	const nMod = $derived(rules.filter(modified).length);
	const bankRules = (b: string) => rules.filter((r) => r.bank === b);
	const filtering = $derived(!!search.trim() || chip !== 'all');
	const anyShown = $derived(rules.some(shown));
	const kindsOf = (r: Rule) => [...new Set(r.outcomes.flatMap((o) => (o === 'expense' ? ['expense'] : o === 'income' || o === 'refund' ? ['income'] : [])))];
	const options = (r: Rule, kind: string) => categories.filter((c) => !c.archived && c.kind === kind);

	async function put(r: Rule, body: Schemas['TemplateRuleIn']) {
		error = '';
		try {
			const out = await ok(client.PUT('/bank-import/template-rules/{id}', { params: { path: { id: r.id } }, body }));
			rules = rules.map((x) => (x.id === r.id ? out : x));
		} catch (err) {
			error = errorText(codeOf(err));
		}
	}
	async function restore(r: Rule) {
		error = '';
		try {
			await ok(client.DELETE('/bank-import/template-rules/{id}', { params: { path: { id: r.id } } }));
			rules = rules.map((x) => (x.id === r.id ? { ...x, default_category_id: null, ignore_to_review: false } : x));
		} catch (err) {
			error = errorText(codeOf(err));
		}
	}

	const enabled = (p: Schemas['PatternOut']) => !p.disabled && !p.muted;
	// A shared pattern is switched off for this user only; a private one is just disabled.
	async function toggle(p: Schemas['PatternOut']) {
		error = '';
		try {
			const out = p.shared
				? await ok(client.PUT('/bank-import/patterns/{id}/mute', { params: { path: { id: p.id } }, body: { muted: enabled(p) } }))
				: await ok(client.PATCH('/bank-import/patterns/{id}', { params: { path: { id: p.id } }, body: { disabled: enabled(p) } }));
			patterns = patterns.map((x) => (x.id === p.id ? out : x));
		} catch (err) {
			error = errorText(codeOf(err));
		}
	}
	const patName = (p: Schemas['PatternOut']) => `${p.domain} · ${t(`pat.kind.${p.kind}` as Key)}`;
	const CHIPS = [['all', t('rules.chip.all')], ...BANKS.map((b) => [b, b]), ['mod', ''], ['ignore', t('rules.chip.ignored')]];
</script>

<section class="{card} mt-4">
	<h2 class="text-lg font-semibold">{t('rules.defaults.title')}</h2>
	<p class="mt-1 text-sm text-muted">{t('rules.defaults.lead')}</p>
	{#if error}<p role="alert" class="mt-2 text-sm text-exp">{error}</p>{/if}
	<label class="relative mt-4 block">
		<span class="sr-only">{t('rules.search')}</span>
		<span class="absolute left-3 top-1/2 -translate-y-1/2 text-muted"><Search class="size-4" aria-hidden="true" /></span>
		<input type="search" bind:value={search} placeholder={t('rules.search_ph')} class="min-h-11 w-full rounded-lg border border-line bg-surface2 pl-9 pr-3 text-[15px]" />
	</label>
	<div class="-mx-4 mt-3 flex gap-2 overflow-x-auto px-4 [scrollbar-width:none] lg:mx-0 lg:px-0">
		{#each CHIPS as [k, label] (k)}
			<button type="button" aria-pressed={chip === k} class="min-h-11 whitespace-nowrap rounded-full px-3 text-sm font-semibold lg:min-h-9 {chip === k ? 'bg-acc text-white' : 'border border-line text-muted'}" onclick={() => (chip = k)}>{k === 'mod' ? t('rules.chip.modified', { n: String(nMod) }) : label}</button>
		{/each}
	</div>
	<p class="mt-3 text-xs text-muted" role="status">{search.trim() ? t('rules.results', { q: search.trim() }) : t('rules.count', { n: String(rules.length), m: String(nMod) })}</p>
	{#if rules.length && !anyShown}<p class="mt-3 text-sm">{t('rules.none')}</p>{/if}
	{#each BANKS as b, i (b)}
		{@const all = bankRules(b)}
		{@const rows = all.filter(shown)}
		{@const mods = all.filter(modified).length}
		{#if rows.length}
			<details open={filtering || i === 0} class="group mt-3 rounded-xl border border-line">
				<summary class="flex min-h-14 cursor-pointer list-none items-center gap-3 px-4">
					<span class="grid size-9 place-items-center rounded-lg bg-surface2 text-acct"><Landmark class="size-5" aria-hidden="true" /></span>
					<span class="min-w-0 flex-1">
						<span class="block font-semibold">{b}</span>
						<span class="text-xs text-muted">{filtering ? t('rules.bank_of', { n: String(rows.length), m: String(all.length) }) : mods ? t('rules.bank_count_mod', { n: String(all.length), m: String(mods) }) : t('rules.bank_count', { n: String(all.length) })}</span>
					</span>
					<ChevronDown class="size-5 text-muted transition-transform group-open:rotate-180" aria-hidden="true" />
				</summary>
				<ul class="divide-y divide-line/60 border-t border-line/60 px-4 pb-2">
					{#each rows as r (r.id)}
						<li class="flex flex-col gap-2 py-3 lg:flex-row lg:items-center lg:gap-4">
							<div class="min-w-0 lg:flex-1">
								<div class="flex flex-wrap items-center gap-x-2 gap-y-1">
									<span class="text-[15px] font-semibold">{name(r)}</span>
									{#each r.outcomes as o (o)}<span class="{badge} {TONE[o]}">{outName(o)}</span>{/each}
									{#if modified(r)}<span class="{badge} bg-acc/15 text-acct">{t('rules.modified')}</span>{/if}
								</div>
								<p class="mt-1 text-xs text-muted">{what(r)}</p>
							</div>
							<div class="flex shrink-0 items-center gap-1 lg:w-80">
								<div class="min-w-0 flex-1">
									{#if r.control === 'category'}
										{@const kinds = kindsOf(r)}
										<label class="relative block">
											<span class="sr-only">{t('rules.category_of', { name: name(r) })}</span>
											<select class="{field} {r.default_category_id ? 'border-acc' : 'border-line'}" value={r.default_category_id ?? ''} onchange={(e) => put(r, { default_category_id: e.currentTarget.value || null, ignore_to_review: false })}>
												<option value="">{t('rules.uncategorised')}</option>
												{#each kinds as k (k)}
													{#if kinds.length > 1}
														<optgroup label={t(k === 'expense' ? 'review.kind_expense' : 'review.kind_income')}>{#each options(r, k) as c (c.id)}<option value={c.id}>{c.name}</option>{/each}</optgroup>
													{:else}
														{#each options(r, k) as c (c.id)}<option value={c.id}>{c.name}</option>{/each}
													{/if}
												{/each}
											</select>
											<span class="pointer-events-none absolute right-3 top-1/2 -translate-y-1/2 text-muted"><ChevronDown class="size-4" aria-hidden="true" /></span>
										</label>
									{:else if r.control === 'review'}
										<div role="radiogroup" aria-label={t('rules.seg')} class="grid w-full grid-cols-2 rounded-lg bg-surface2 p-0.5 text-sm font-semibold">
											{#each [false, true] as to (to)}
												<button type="button" role="radio" aria-checked={r.ignore_to_review === to} class="min-h-10 rounded-md px-3 {r.ignore_to_review === to ? 'border border-line bg-surface shadow-sm' : 'text-muted'}" onclick={() => r.ignore_to_review !== to && put(r, { default_category_id: null, ignore_to_review: to })}>{to ? t('rules.seg.review') : t('rules.seg.ignore')}</button>
											{/each}
										</div>
									{:else}
										<p class="flex items-start gap-1.5 text-xs text-muted"><Lock class="mt-0.5 size-3.5 shrink-0" aria-hidden="true" /><span>{t('rules.fixed', { why: why(r) })}</span></p>
									{/if}
								</div>
								{#if r.control !== 'fixed'}
									{#if modified(r)}
										<button type="button" class="grid size-11 place-items-center rounded-lg text-muted" aria-label={t('rules.restore_named', { name: name(r) })} title={t('rules.restore')} onclick={() => restore(r)}><RotateCcw class="size-4" aria-hidden="true" /></button>
									{:else}<span class="size-11 shrink-0"></span>{/if}
								{/if}
							</div>
						</li>
					{/each}
				</ul>
			</details>
		{/if}
	{/each}
	<p class="mt-4 flex gap-2 rounded-lg bg-surface2 px-3 py-2 text-xs text-muted"><Info class="mt-0.5 size-4 shrink-0" aria-hidden="true" /><span>{t('rules.order')}</span></p>
</section>

{#if !filtering}
	<section class="{card} mt-4">
		<div class="flex items-start gap-3">
			<span class="grid size-10 shrink-0 place-items-center rounded-lg bg-surface2 text-acct"><Sparkles class="size-5" aria-hidden="true" /></span>
			<div class="min-w-0">
				<h2 class="text-lg font-semibold">{t('rules.pat.title')}</h2>
				<p class="mt-1 text-sm text-muted">{t('rules.pat.lead')}</p>
			</div>
		</div>
		{#if !patterns.length}<p class="mt-3 text-sm">{t('rules.pat.empty')}</p>{/if}
		<ul class="mt-3 divide-y divide-line/60">
			{#each patterns as p (p.id)}
				<li class="flex min-h-14 items-center gap-3 py-2">
					<div class="min-w-0 flex-1">
						<div class="flex flex-wrap items-center gap-x-2 gap-y-1">
							<span class="text-[15px] font-semibold">{t(`pat.kind.${p.kind}` as Key)}</span>
							<span class="{badge} {p.shared ? 'bg-acc/15 text-acct' : 'bg-surface2 text-muted'}">{p.shared ? t('rules.pat.shared') : t('rules.pat.mine')}</span>
							{#if p.failing}<span class="{badge} bg-warn/15 text-warn">{t('rules.pat.failing', { n: String(p.failing) })}</span>{/if}
						</div>
						<p class="num mt-0.5 text-xs text-muted">{p.domain}</p>
					</div>
					<button type="button" role="switch" aria-checked={enabled(p)} aria-label={t(enabled(p) ? 'rules.pat.on' : 'rules.pat.off', { name: patName(p) })} class="grid h-11 w-12 shrink-0 place-items-center" onclick={() => toggle(p)}>
						<span class="relative h-6 w-11 rounded-full {enabled(p) ? 'bg-incf' : 'border border-line bg-surface2'}"><span class="absolute top-0.5 size-5 rounded-full bg-white shadow {enabled(p) ? 'right-0.5' : 'left-0.5'}"></span></span>
					</button>
				</li>
			{/each}
		</ul>
		<a href="/settings?tab=assistant" class="mt-2 inline-flex min-h-11 items-center gap-1.5 text-sm font-semibold text-acct"><Sparkles class="size-4" aria-hidden="true" />{t('rules.pat.manage')}</a>
	</section>

	<details class="group {card} mt-4">
		<summary class="flex min-h-11 cursor-pointer list-none items-center gap-3">
			<span class="grid size-10 shrink-0 place-items-center rounded-lg bg-surface2 text-acct"><Layers class="size-5" aria-hidden="true" /></span>
			<span class="min-w-0 flex-1">
				<span class="block text-lg font-semibold">{t('rules.join.title')}</span>
				<span class="text-sm text-muted">{t('rules.join.lead')}</span>
			</span>
			<ChevronDown class="size-5 text-muted transition-transform group-open:rotate-180" aria-hidden="true" />
		</summary>
		<ol class="mt-3 list-decimal space-y-2 pl-5 text-sm">
			<li>{t('rules.join.1')}</li>
			<li>{t('rules.join.2')}</li>
			<li>{t('rules.join.3')}</li>
			<li>{t('rules.join.4')}</li>
		</ol>
		<p class="mt-3 flex gap-2 rounded-lg bg-surface2 px-3 py-2 text-xs text-muted"><Info class="mt-0.5 size-4 shrink-0" aria-hidden="true" />{t('rules.join.note')}</p>
	</details>
{/if}
