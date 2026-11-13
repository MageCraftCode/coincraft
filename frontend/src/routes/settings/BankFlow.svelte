<script lang="ts">
	import { ArrowLeft, Check, ChevronLeft, ChevronRight, CircleCheck, CircleHelp, CircleX, Cpu, Info, Mail, Plus, RefreshCw, Send, ShieldAlert, ShieldCheck, TriangleAlert, Users, X } from '@lucide/svelte';
	import { client, codeOf, ok, type Schemas } from '#lib/api.ts';
	import { errorText, i18n, t, type Key } from '#lib/i18n.svelte.ts';
	import { formatMoney } from '#lib/money.ts';
	import Loader from '#lib/ui/Loader.svelte';
	import Busy from '#lib/ui/Busy.svelte';

	// Add (or regenerate) the pattern of one bank with the AI assistant: samples → review → generate → result → saved.
	let { domain, label, replaces, isAdmin, onexit }: { domain: string; label: string; replaces?: string; isAdmin: boolean; onexit: (saved: boolean) => void } = $props();

	type Step = 'samples' | 'review' | 'generating' | 'result' | 'saved';
	type Src = { label?: string; regex?: string; fixed?: string };
	type PatternJson = { domain: string; subject_regex: string; money_format: 'us' | 'eu'; kind: string; ignore_reason: string | null; fields: { amount: Src; currency: Src; date: Src; time?: Src | null; merchant?: Src | null; hint?: { kind: string; regex: string } | null } | null };
	const STEPS: [Step, Key][] = [
		['samples', 'flow.s.samples'],
		['review', 'flow.s.review'],
		['generating', 'flow.s.generate'],
		['result', 'flow.s.result']
	];
	const MIN = 2,
		MAX = 3,
		PREVIEW = 4;

	// svelte-ignore state_referenced_locally
	let step = $state<Step>('samples'),
		error = $state(''),
		busy = $state(false),
		replacing = $state(replaces);
	let mails = $state<Schemas['SenderMailOut'][] | null>(null),
		picked = $state<string[]>([]);
	let anon = $state<Schemas['AnonOut'] | null>(null),
		seen = $state<string[]>([]),
		decided = $state<Record<string, 'hide' | 'keep'>>({}),
		applied = $state('');
	let gstage = $state(1),
		genError = $state(''),
		pattern = $state<PatternJson | null>(null),
		check = $state<Schemas['CheckOut'] | null>(null),
		showAll = $state(false),
		savedPattern = $state<Schemas['PatternOut'] | null>(null),
		run = 0;

	const idx = $derived(STEPS.findIndex(([s]) => s === step));
	const hideList = $derived(seen.filter((w) => decided[w] === 'hide')),
		keepList = $derived(seen.filter((w) => decided[w] === 'keep')),
		undecided = $derived(seen.filter((w) => !decided[w])),
		dirty = $derived(JSON.stringify([hideList, keepList]) !== applied),
		digitRuns = $derived(anon?.samples.reduce((n, s) => n + s.digit_runs, 0) ?? 0),
		canSend = $derived(!!anon?.clean && !dirty && !!anon.provider && !busy);
	const who = (p?: string | null) => t(`ai.who.${p ?? 'compatible'}` as Key);
	const body = () => ({ domain, msgids: picked, words: hideList, not_personal: keepList });

	async function guard<T>(f: () => Promise<T>): Promise<T | undefined> {
		error = '';
		busy = true;
		try {
			return await f();
		} catch (err) {
			error = errorText(codeOf(err));
		} finally {
			busy = false;
		}
	}

	$effect(() => {
		void guard(async () => {
			mails = await ok(client.GET('/bank-import/senders/{domain}/mails', { params: { path: { domain } } }));
		});
	});

	function toggle(id: string) {
		picked = picked.includes(id) ? picked.filter((p) => p !== id) : [...picked, id];
	}

	async function review() {
		const a = await guard(() => ok(client.POST('/bank-import/patterns/anonymize', { body: body() })));
		if (!a) return;
		anon = a;
		for (const c of a.samples.flatMap((s) => s.candidates)) if (!seen.includes(c)) seen.push(c);
		applied = JSON.stringify([hideList, keepList]);
		step = 'review';
	}
	const toReview = () => {
		anon = null;
		seen = [];
		decided = {};
		return review();
	};

	async function generate() {
		const me = ++run;
		step = 'generating';
		gstage = 1;
		genError = '';
		pattern = check = null;
		showAll = false;
		try {
			const g = await ok(client.POST('/bank-import/patterns/generate', { body: body() }));
			if (me !== run) return;
			pattern = g.pattern as unknown as PatternJson;
			gstage = 2;
			check = await ok(client.POST('/bank-import/patterns/validate', { body: { pattern: g.pattern, words: hideList } }));
		} catch (err) {
			if (me !== run) return;
			genError = codeOf(err);
		}
		if (me === run) step = 'result';
	}
	function cancelGenerate() {
		run++;
		step = 'review';
	}

	async function save() {
		const p = await guard(() => ok(client.POST('/bank-import/patterns', { body: { pattern: pattern as unknown as Record<string, never>, replaces: replacing ?? null, words: hideList } })));
		if (p) {
			savedPattern = p;
			step = 'saved';
		}
	}
	function again() {
		replacing = undefined;
		picked = [];
		anon = null;
		savedPattern = null;
		step = 'samples';
	}

	// Replaced values and unjudged words of a sample as marked segments, longest first so a phrase wins over its words.
	type Seg = { t: string; k: 'plain' | 'rep' | 'cand' | 'kept' };
	function segments(s: Schemas['SampleOut']): Seg[] {
		const marks = new Map<string, Seg['k']>();
		for (const w of s.replaced) marks.set(w, 'rep');
		// a word marked "hide" is still in the text until the decisions are applied
		for (const w of seen) marks.set(w, decided[w] === 'keep' ? 'kept' : 'cand');
		const tokens = [...marks.keys()].sort((a, b) => b.length - a.length);
		if (!tokens.length) return [{ t: s.text, k: 'plain' }];
		const re = new RegExp(`(?<![\\p{L}\\p{N}])(${tokens.map((w) => w.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')).join('|')})(?![\\p{L}\\p{N}])`, 'gu');
		const out: Seg[] = [];
		let last = 0;
		for (const m of s.text.matchAll(re)) {
			if (m.index > last) out.push({ t: s.text.slice(last, m.index), k: 'plain' });
			out.push({ t: m[0], k: marks.get(m[0]) ?? 'rep' });
			last = m.index + m[0].length;
		}
		if (last < s.text.length) out.push({ t: s.text.slice(last), k: 'plain' });
		return out;
	}
	const subjectOf = (text: string) => text.split('\n', 1)[0].replace(/^Subject: /, '');

	const src = (s?: Src | null) => (s?.label ? t('flow.res.field_label', { label: s.label }) : s?.fixed ? t('flow.res.field_fixed', { value: s.fixed }) : t('flow.res.field_regex'));
	const kindName = (k: string) => t(`pat.kind.${k}` as Key);
	const summary = $derived.by(() => {
		const p = pattern;
		if (!p) return [];
		if (!p.fields) return [t('flow.res.ignore', { reason: p.ignore_reason ?? '' })];
		const f = p.fields;
		return [t('flow.res.amount', { src: src(f.amount) }), t('flow.res.currency', { src: src(f.currency) }), t('flow.res.date', { src: src(f.date) }), ...(f.merchant ? [t('flow.res.merchant', { src: src(f.merchant) })] : []), ...(f.hint ? [t('flow.res.hint', { kind: t(f.hint.kind === 'card' ? 'flow.res.hint_card' : 'flow.res.hint_account'), src: src(f.hint) })] : [])];
	});
	const claimed = $derived((check?.read ?? 0) + (check?.failed ?? 0));
	const shown = $derived(check ? (showAll ? check.items : check.items.filter((i) => i.status !== 'not_matched').slice(0, PREVIEW)) : []);
	const kindOf = (k?: string | null) => (k === 'income' || k === 'refund' ? 'text-inc' : 'text-exp');

	const card = 'rounded-xl border border-line/60 bg-surface p-4 lg:p-6';
	const btn = 'inline-flex min-h-11 items-center justify-center gap-2 rounded-lg px-4 text-sm font-semibold disabled:opacity-50';
	const primary = `${btn} bg-acc text-white`;
	const outline = `${btn} border border-line`;
	const mark = 'rounded px-1 font-medium text-ink';
</script>

{#snippet head(title: string, sub?: string)}
	<h2 class="text-xl font-semibold">{title}</h2>
	{#if sub}<p class="mt-1 text-sm text-muted">{sub}</p>{/if}
{/snippet}
{#snippet banner(tone: 'bad' | 'warn', Icon: typeof ShieldAlert, title: string, text: string)}
	<div role="alert" class="mt-4 flex gap-3 rounded-xl border p-4 {tone === 'bad' ? 'border-exp/60 bg-expf/10' : 'border-amber-500/50 bg-amber-500/10'}">
		<Icon class="mt-0.5 size-5 shrink-0 {tone === 'bad' ? 'text-exp' : 'text-amber-600 dark:text-amber-400'}" aria-hidden="true" />
		<div class="min-w-0 text-sm"><p class="font-semibold">{title}</p><p class="mt-1">{text}</p></div>
	</div>
{/snippet}
{#snippet count(n: number, text: string, tone = '')}
	<div class="min-w-0 rounded-xl bg-surface2 p-3 text-center"><p class="num text-2xl font-semibold {tone}">{n}</p><p class="mt-0.5 text-xs text-muted">{text}</p></div>
{/snippet}

<div class="mb-3 flex items-center gap-2 text-sm text-muted">
	<button type="button" class="inline-flex min-h-11 items-center gap-1 font-semibold text-acct" onclick={() => onexit(step === 'saved')}><ChevronLeft class="size-4" aria-hidden="true" />{t('flow.bank')}</button>
	<span aria-hidden="true">/</span><span class="num min-w-0 truncate">{domain}</span>
</div>

{#if step !== 'saved'}
	<div class="mb-5">
		<p class="mb-2 text-sm sm:hidden"><span class="font-semibold">{t('flow.step_of', { n: String(idx + 1) })}</span> <span class="text-muted">· {t(STEPS[idx][1])}</span></p>
		<ol class="flex gap-1.5 sm:gap-0" aria-label={t('flow.progress')}>
			{#each STEPS as [s, text], i (s)}
				<li aria-current={i === idx ? 'step' : undefined} class="min-w-0 flex-1">
					<div class="h-1.5 rounded-full sm:hidden {i <= idx ? 'bg-acc' : 'bg-line'}"></div>
					<div class="hidden items-center gap-2 pr-2 sm:flex">
						<span class="grid size-7 shrink-0 place-items-center rounded-full text-xs font-semibold {i < idx ? 'bg-acc text-white' : i === idx ? 'text-acct ring-2 ring-acc' : 'border border-line text-muted'}">{#if i < idx}<Check class="size-4" aria-hidden="true" />{:else}{i + 1}{/if}</span>
						<span class="truncate text-sm {i === idx ? 'font-semibold' : 'text-muted'}">{t(text)}</span>
						<span class="h-px flex-1 {i < idx ? 'bg-acc' : 'bg-line'}"></span>
					</div>
				</li>
			{/each}
		</ol>
	</div>
{/if}

{#if step === 'samples'}
	<div class={card}>
		{@render head(t('flow.samples.title'), mails ? t('flow.samples.lead', { domain, n: String(mails.length) }) : '')}
		{#if error}<p role="alert" class="mt-3 text-exp">{error}</p>{/if}
		{#if !mails && !error}<div class="mt-4"><Loader label={t('bank.reading')} sub={t('common.minute')} /></div>{/if}
		{#if mails}
			{#if !mails.length}<p class="mt-4 text-sm">{t('flow.samples.none')}</p>{:else}
				<p class="mt-4 flex items-center gap-2 text-sm" role="status"><span class="inline-flex items-center gap-1 rounded-full bg-budf/15 px-2 py-0.5 text-xs font-medium text-bud"><Check class="size-3.5" aria-hidden="true" />{t('flow.samples.chosen', { n: String(picked.length) })}</span><span class="text-muted">{t('flow.samples.range')}</span></p>
				<ul class="mt-3 divide-y divide-line/60 overflow-hidden rounded-xl border border-line/60" aria-label={t('flow.samples.title')}>
					{#each mails as m (m.msgid)}
						{@const on = picked.includes(m.msgid)}
						<li>
							<label class="flex min-h-14 items-start gap-3 px-4 py-2 {on ? 'bg-surface2' : ''}">
								<input type="checkbox" class="mt-1 size-5 shrink-0 accent-[var(--acc)]" checked={on} disabled={!on && picked.length >= MAX} onchange={() => toggle(m.msgid)} />
								<span class="min-w-0 flex-1"><span class="block break-words text-[15px] font-medium">{m.subject}</span><span class="num block text-xs text-muted">{m.date}</span></span>
							</label>
						</li>
					{/each}
				</ul>
			{/if}
			<p class="mt-3 flex items-start gap-2 text-sm text-muted"><Info class="mt-0.5 size-4 shrink-0" aria-hidden="true" />{t('flow.samples.note')}</p>
		{/if}
		<div class="mt-6 flex flex-col-reverse gap-2 sm:flex-row sm:justify-between">
			<button type="button" class={outline} onclick={() => onexit(false)}><ArrowLeft class="size-4" aria-hidden="true" />{t('flow.cancel')}</button>
			<button type="button" class={primary} disabled={busy || picked.length < MIN || picked.length > MAX} aria-busy={busy} onclick={toReview}><Busy {busy} label={t('common.working')}>{t('flow.samples.go')}<ChevronRight class="size-4" aria-hidden="true" /></Busy></button>
		</div>
	</div>
{:else if step === 'review' && anon}
	<div class={card}>
		{@render head(t('flow.review.title'), t('flow.review.lead'))}
		<p class="mt-3 flex flex-wrap items-center gap-x-4 gap-y-1 text-xs text-muted">
			<span class="inline-flex items-center gap-1.5"><mark class="{mark} bg-amber-500/25">…</mark>{t('flow.review.legend_rep')}</span>
			{#if seen.length}<span class="inline-flex items-center gap-1.5"><mark class="{mark} bg-expf/25 underline decoration-exp decoration-wavy">…</mark>{t('flow.review.legend_cand')}</span>{/if}
		</p>
		{#if digitRuns > 0}{@render banner('bad', ShieldAlert, t('flow.review.blocked_digits_t'), t('flow.review.blocked_digits', { n: String(digitRuns) }))}{/if}
		{#if error}<p role="alert" class="mt-3 text-exp">{error}</p>{/if}
		<ul class="mt-4 space-y-3">
			{#each anon.samples as s, i (s.msgid)}
				<li class="overflow-hidden rounded-xl border {s.digit_runs ? 'border-exp/60' : 'border-line/60'}">
					<div class="flex flex-wrap items-center justify-between gap-x-3 bg-surface2 px-4 py-2 text-xs text-muted"><span class="font-semibold text-ink">{t('flow.review.sample', { n: String(i + 1), subject: subjectOf(s.text) })}</span></div>
					<p class="whitespace-pre-wrap break-words px-4 py-3 text-sm leading-relaxed" data-testid="flow-sample">{#each segments(s) as g, j (j)}{#if g.k === 'plain'}{g.t}{:else if g.k === 'rep'}<mark class="{mark} bg-amber-500/25">{g.t}</mark>{:else if g.k === 'kept'}<mark class="{mark} bg-surface2 underline decoration-muted decoration-dotted">{g.t}</mark>{:else}<mark class="{mark} bg-expf/25 underline decoration-exp decoration-wavy">{g.t}</mark>{/if}{/each}</p>
				</li>
			{/each}
		</ul>

		{#if seen.length}
			<section class="mt-4 rounded-xl border border-line/60 p-4" aria-labelledby="flow-words">
				<h3 id="flow-words" class="text-[15px] font-semibold">{t('flow.review.words_title')}</h3>
				<p class="mt-1 text-sm text-muted">{t('flow.review.words_lead')}</p>
				<ul class="mt-3 space-y-3">
					{#each seen as w (w)}
						<li>
							<fieldset class="flex flex-col gap-2 sm:flex-row sm:items-center sm:justify-between">
								<legend class="sr-only">{t('flow.review.decide_for', { word: w })}</legend>
								<span class="break-words text-[15px] font-medium" aria-hidden="true">«{w}»</span>
								<div class="flex gap-2">
									{#each ['hide', 'keep'] as const as d (d)}
										<label class="inline-flex min-h-11 flex-1 cursor-pointer items-center justify-center gap-2 rounded-lg border px-3 text-sm font-semibold has-[:checked]:border-acc has-[:checked]:bg-surface2 has-[:checked]:ring-1 has-[:checked]:ring-acc has-[:focus-visible]:ring-2 sm:flex-none {decided[w] === d ? '' : 'border-line'}">
											<input type="radio" class="sr-only" name="w-{w}" checked={decided[w] === d} onchange={() => (decided[w] = d)} />{t(d === 'hide' ? 'flow.review.hide' : 'flow.review.keep')}
										</label>
									{/each}
								</div>
							</fieldset>
						</li>
					{/each}
				</ul>
				{#if undecided.length}<p class="mt-3 flex gap-2 text-sm text-muted"><TriangleAlert class="mt-0.5 size-4 shrink-0 text-amber-600 dark:text-amber-400" aria-hidden="true" />{t('flow.review.blocked_words')}</p>
				{:else if dirty}<p class="mt-3 flex gap-2 text-sm text-muted"><Info class="mt-0.5 size-4 shrink-0" aria-hidden="true" />{t('flow.review.dirty')}</p>{/if}
				<button type="button" class="{outline} mt-3 w-full sm:w-auto" disabled={busy || !dirty || !!undecided.length} aria-busy={busy} onclick={review}><Busy {busy} label={t('common.working')}><RefreshCw class="size-4" aria-hidden="true" />{t('flow.review.apply')}</Busy></button>
			</section>
		{/if}

		<div class="mt-4 flex gap-3 rounded-xl bg-surface2 p-4 text-sm">
			<Send class="mt-0.5 size-5 shrink-0 text-acct" aria-hidden="true" />
			<div class="min-w-0">
				{#if anon.provider}
					<p data-testid="flow-provider">{t('flow.review.to', { who: who(anon.provider) })}</p>
					<p class="mt-1 text-muted">{t('flow.review.to_d')} <a href="/settings?tab=assistant" class="font-semibold text-acct">{t('flow.review.change')}</a></p>
				{:else}
					<p class="font-semibold">{t('flow.review.none_t')}</p>
					<p class="mt-1 text-muted">{t('flow.review.none_d')} <a href="/settings?tab=assistant" class="font-semibold text-acct">{t('flow.review.change')}</a></p>
				{/if}
			</div>
		</div>
		<div class="mt-6 flex flex-col-reverse gap-2 sm:flex-row sm:justify-between">
			<button type="button" class={outline} onclick={() => (step = 'samples')}><ArrowLeft class="size-4" aria-hidden="true" />{digitRuns ? t('flow.other_samples') : t('flow.back')}</button>
			<button type="button" class={primary} disabled={!canSend} onclick={generate}>{t('flow.review.send')}<Send class="size-4" aria-hidden="true" /></button>
		</div>
	</div>
{:else if step === 'generating'}
	{#snippet stage(n: number, title: string, text: string)}
		<li class="flex items-start gap-3">
			<span class="grid size-8 shrink-0 place-items-center rounded-full {gstage > n ? 'bg-acc text-white' : gstage === n ? 'text-acct ring-2 ring-acc' : 'border border-line text-muted'}">
				{#if gstage > n}<Check class="size-4" aria-hidden="true" />{:else if gstage === n}<Loader size="sm" />{:else}<CircleHelp class="size-4" aria-hidden="true" />{/if}
			</span>
			<div class="min-w-0"><p class="text-[15px] font-semibold {gstage < n ? 'text-muted' : ''}">{title}</p><p class="text-sm text-muted">{text}</p></div>
		</li>
	{/snippet}
	<div class={card} role="status" aria-live="polite">
		{@render head(t('flow.gen.title'), t('flow.gen.lead'))}
		<ol class="mt-6 space-y-5">
			{@render stage(0, t('flow.gen.sent'), t('flow.gen.sent_d', { n: String(picked.length), who: who(anon?.provider) }))}
			{@render stage(1, t('flow.gen.propose'), t('flow.gen.propose_d'))}
			{@render stage(2, t('flow.gen.test'), t('flow.gen.test_d'))}
		</ol>
		<div class="mt-6 flex justify-end"><button type="button" class={outline} onclick={cancelGenerate}><X class="size-4" aria-hidden="true" />{t('flow.cancel')}</button></div>
	</div>
{:else if step === 'result'}
	<div class={card}>
		{#if genError || !check}
			{@render head(t('flow.res.bad_t'))}
			{@render banner('bad', ShieldAlert, errorText(genError), genError === 'pattern_invalid' || genError === 'llm_bad_output' ? t('flow.res.bad_pattern') : t('flow.res.bad_other'))}
			<div class="mt-6 flex flex-col-reverse gap-2 sm:flex-row sm:justify-between">
				<button type="button" class={outline} onclick={() => (step = 'samples')}><ArrowLeft class="size-4" aria-hidden="true" />{t('flow.other_samples')}</button>
				<button type="button" class={primary} onclick={generate}><RefreshCw class="size-4" aria-hidden="true" />{t('flow.retry')}</button>
			</div>
		{:else}
			{@render head(t('flow.res.title'), t('flow.res.lead', { domain }))}
			<div class="mt-4 rounded-xl border border-line/60 p-4" data-testid="flow-summary">
				<p class="text-xs font-semibold uppercase tracking-wide text-muted">{t('flow.res.understood')}</p>
				<p class="mt-2 text-[15px] leading-relaxed"><b>{kindName(pattern?.kind ?? 'expense')}</b>{' · ' + summary.join(' · ')}</p>
				<dl class="mt-3 grid grid-cols-[auto_1fr] gap-x-4 gap-y-1 text-sm text-muted">
					<dt>{t('flow.res.subject')}</dt><dd class="break-words text-ink">{t('flow.res.subject_v', { re: (pattern?.subject_regex ?? '').replace(/^\(\?i\)\^?/, '') })}</dd>
					<dt>{t('flow.res.sender')}</dt><dd class="num break-all text-ink">{pattern?.domain}</dd>
					<dt>{t('flow.res.money')}</dt><dd class="text-ink">{t(pattern?.money_format === 'eu' ? 'flow.res.money_eu' : 'flow.res.money_us')}</dd>
				</dl>
			</div>
			<div class="mt-4 grid grid-cols-3 gap-2" data-testid="flow-counts">
				{@render count(check.read, t('flow.res.read'), 'text-inc')}
				{@render count(check.failed, t('flow.res.failed'), 'text-exp')}
				{@render count(check.not_matched, t('flow.res.not_matched'))}
			</div>
			<p class="mt-2 text-xs text-muted">{t('flow.res.count_note')}</p>
			{#if check.can_save}
				<p class="mt-3 flex items-center gap-2 text-sm font-semibold text-inc" role="status" data-testid="flow-coverage"><CircleCheck class="size-5 shrink-0" aria-hidden="true" />{t('flow.res.cov_ok', { pct: String(check.coverage_pct), read: String(check.read), claimed: String(claimed) })}</p>
			{:else}
				{@render banner('bad', TriangleAlert, t('flow.res.cov_low_t', { pct: String(check.coverage_pct) }), t('flow.res.cov_low_d', { read: String(check.read), claimed: String(claimed) }))}
			{/if}
			<h3 class="mt-5 text-sm text-muted">{t('flow.res.preview')}</h3>
			<ul class="mt-3 divide-y divide-line/60 overflow-hidden rounded-xl border border-line/60" aria-label={t('flow.res.preview')}>
				{#each shown as it (it.msgid)}
					<li class="flex items-start gap-3 px-4 py-2.5">
						<span class="mt-0.5 {it.status === 'failed' ? 'text-exp' : it.status === 'not_matched' ? 'text-muted' : 'text-inc'}">
							{#if it.status === 'failed'}<CircleX class="size-5" aria-hidden="true" />{:else if it.status === 'not_matched'}<Mail class="size-5" aria-hidden="true" />{:else}<CircleCheck class="size-5" aria-hidden="true" />{/if}
						</span>
						<div class="min-w-0 flex-1">
							<div class="flex justify-between gap-2">
								<p class="truncate text-[15px] font-medium">{it.status === 'read' ? (it.merchant ?? it.subject) : it.status === 'ignored' ? t('flow.res.ignored_row') : it.status === 'failed' ? t('flow.res.failed_row') : t('flow.res.not_matched_row')}</p>
								{#if it.amount && it.currency}<span class="num shrink-0 font-semibold {kindOf(it.kind)}">{formatMoney(it.amount, it.currency, i18n.lang)}</span>{/if}
							</div>
							<p class="num truncate text-xs text-muted">{it.date} · {it.subject}</p>
						</div>
					</li>
				{/each}
			</ul>
			{#if check.items.length > PREVIEW}<button type="button" class="min-h-11 w-full py-3 text-center text-sm font-semibold text-acct" onclick={() => (showAll = !showAll)}>{showAll ? t('flow.res.show_less') : t('flow.res.show_all', { n: String(check.items.length) })}</button>{/if}
			{#if replacing}<p class="mt-3 flex gap-2 rounded-xl bg-surface2 p-3 text-sm"><RefreshCw class="mt-0.5 size-4 shrink-0" aria-hidden="true" />{t('flow.res.replaces')}</p>{/if}
			<p class="mt-3 flex gap-2 rounded-xl bg-surface2 p-3 text-sm"><Users class="mt-0.5 size-4 shrink-0" aria-hidden="true" />{t(isAdmin ? 'flow.res.who_shared' : 'flow.res.who_private')}</p>
			{#if error}<p role="alert" class="mt-3 text-exp">{error}</p>{/if}
			<div class="mt-4 flex flex-col-reverse gap-2 sm:flex-row sm:justify-between">
				<button type="button" class={outline} onclick={() => (step = 'samples')}><ArrowLeft class="size-4" aria-hidden="true" />{t('flow.other_samples')}</button>
				<div class="flex flex-col gap-2 sm:flex-row">
					{#if !check.can_save}<button type="button" class={outline} onclick={generate}><RefreshCw class="size-4" aria-hidden="true" />{t('flow.retry')}</button>{/if}
					<button type="button" class={primary} disabled={!check.can_save || busy} aria-busy={busy} onclick={save}><Busy {busy} label={t('common.saving')}>{t('flow.res.save')}<Check class="size-4" aria-hidden="true" /></Busy></button>
				</div>
			</div>
		{/if}
	</div>
{:else if step === 'saved' && savedPattern}
	<div class={card}>
		<div class="flex items-start gap-3">
			<span class="grid size-10 shrink-0 place-items-center rounded-full bg-incf/15 text-inc"><CircleCheck class="size-6" aria-hidden="true" /></span>
			<div class="min-w-0">
				<h2 class="text-xl font-semibold" data-testid="flow-done">{t('flow.done.title', { bank: label })}</h2>
				<p class="mt-1 text-sm text-muted">{t('flow.done.lead', { subject: savedPattern.subject_regex, kind: kindName(savedPattern.kind).toLowerCase() })}</p>
			</div>
		</div>
		<ul class="mt-5 space-y-3 text-sm">
			<li class="flex gap-3"><Users class="mt-0.5 size-5 shrink-0 text-acct" aria-hidden="true" /><p data-testid="flow-done-scope">{t(savedPattern.shared ? 'flow.done.shared' : 'flow.done.private')}</p></li>
			<li class="flex gap-3"><Cpu class="mt-0.5 size-5 shrink-0 text-acct" aria-hidden="true" /><p>{t('flow.done.local')}</p></li>
			<li class="flex gap-3"><ShieldCheck class="mt-0.5 size-5 shrink-0 text-acct" aria-hidden="true" /><p>{t('flow.done.admin')}</p></li>
		</ul>
		<p class="mt-5 flex gap-2 rounded-xl bg-surface2 p-3 text-sm"><Info class="mt-0.5 size-4 shrink-0" aria-hidden="true" />{t('flow.done.more')}</p>
		<div class="mt-6 flex flex-col-reverse gap-2 sm:flex-row sm:justify-between">
			<button type="button" class={outline} onclick={again}><Plus class="size-4" aria-hidden="true" />{t('flow.done.again')}</button>
			<button type="button" class={primary} onclick={() => onexit(true)}>{t('flow.done.continue')}<ChevronRight class="size-4" aria-hidden="true" /></button>
		</div>
	</div>
{/if}
