<script lang="ts">
	import { ArrowLeft, CalendarClock, Check, CircleAlert, CircleQuestionMark, CircleX, Funnel, Info, Lightbulb, Link, Lock, Search, TriangleAlert, Unlink, X } from '@lucide/svelte';
	import { untrack } from 'svelte';
	import { client, codeOf, ok, type Schemas } from '#lib/api.ts';
	import { iconFor } from '#lib/categoryIcons.ts';
	import { errorText, i18n, t, type Key } from '#lib/i18n.svelte.ts';
	import { currencySymbol, formatMoney, fromUnits, groupAmount, parseGrouped, units } from '#lib/money.ts';
	import Busy from '#lib/ui/Busy.svelte';

	// "Mis reglas" new/edit: merchant → category, plus the planned recurring charges its bank movements fulfil, each
	// with its own amount and days margin. Nothing is written until Save; the picker only fills the list.
	type Charge = Omit<Schemas['LinkedChargeOut'], 'amount_tolerance'> & { margin: string };
	let { rule, rules, categories, onsaved, onclose }: { rule: Schemas['BankRuleOut'] | null; rules: Schemas['BankRuleOut'][]; categories: Schemas['CategoryOut'][]; onsaved: () => void | Promise<void>; onclose: () => void } = $props();
	const initial = untrack(() => rule?.charges ?? []);
	const decimal = (s: string | null | undefined) => (!s ? '' : groupAmount(s, i18n.lang));
	// On blur a valid margin is shown grouped like other amounts; an invalid one stays as typed.
	const regroup = (c: Charge) => {
		const m = parseGrouped(c.margin, i18n.lang);
		if (m !== null) c.margin = groupAmount(m, i18n.lang);
	};
	let dialog: HTMLDialogElement;
	let merchant = $state(''),
		categoryId = $state(untrack(() => rule?.category_id ?? '')),
		linked = $state<Charge[]>(initial.map((c) => ({ ...c, margin: decimal(c.amount_tolerance) }))),
		view = $state<'rule' | 'picker'>('rule'),
		all = $state<Schemas['RuleOut'][] | null>(null),
		accounts = $state<Schemas['AccountOut'][]>([]),
		query = $state(''),
		picked = $state<string[]>([]),
		error = $state(''),
		busy = $state(false),
		isPattern = $state(false),
		perr = $state(''),
		preview = $state<Schemas['PatternPreviewOut'] | null>(null),
		testing = $state(false),
		help = $state<HTMLDialogElement>();
	$effect(() => dialog.showModal());
	const pat = $derived(rule ? rule.pattern : isPattern);
	const name = $derived(rule?.merchant ?? merchant.trim());
	// The errors the backend gives for a pattern show under the field (title + hint); the others in the general alert.
	const PAT_ERRORS = ['invalid_pattern', 'pattern_too_long', 'pattern_too_complex', 'pattern_too_broad', 'too_many_patterns'];
	const fail = (code: string) => (PAT_ERRORS.includes(code) && !rule ? (perr = code) : (error = errorText(code)));
	const edited = () => ((perr = ''), (preview = null));
	const SHOWN = 5;
	const CHEAT = [['.', 'bank.pat.c_any'], ['.*', 'bank.pat.c_text'], ['?', 'bank.pat.c_opt'], ['(a|b)', 'bank.pat.c_alt'], ['\\d', 'bank.pat.c_digit'], ['\\.', 'bank.pat.c_dot'], ['[0-9]{4}', 'bank.pat.c_four']] as const;
	const EXAMPLES = [
		['(seguro )?vida.*', [['seguro vida plan a', true], ['vida debito ejemplo /2026-10-01 (ref 13268141)', true], ['seguro auto', false]]],
		['mercado ejemplo (norte|sur)', [['mercado ejemplo norte', true], ['mercado ejemplo este', false]]]
	] as const;

	const cat = (id?: string | null) => categories.find((c) => c.id === id);
	const accName = (id: string) => accounts.find((a) => a.id === id)?.name ?? '';
	const title = (c: { description: string; category_name?: string | null }) => c.description || c.category_name || t('entries.no_category');
	const money = (amount: string, currency: string) => formatMoney(amount, currency, i18n.lang);
	function when(freq: string, anchor: string) {
		const f = (o: Intl.DateTimeFormatOptions) => new Intl.DateTimeFormat(i18n.lang === 'es' ? 'es-CR' : 'en-US', { ...o, timeZone: 'UTC' }).format(new Date(`${anchor}T12:00:00Z`));
		if (freq === 'weekly') return `${t('entry.repeat_weekly')} · ${f({ weekday: 'long' })}`;
		if (freq === 'yearly') return `${t('entry.repeat_yearly')} · ${f({ day: 'numeric', month: 'short' })}`;
		return `${t('entry.repeat_monthly')} · ${t('bank.link.day', { n: String(Number(anchor.slice(8))) })}`;
	}
	// The amounts a margin lets through, from strings only (BigInt units).
	function range(c: Charge) {
		const n = String(c.match_days ?? 0);
		if (!c.margin.trim()) return t('bank.link.range_any', { n });
		const m = parseGrouped(c.margin, i18n.lang);
		if (m === null) return t('err.invalid_amount_tolerance');
		const lo = units(c.amount) - units(m);
		return t('bank.link.range', { lo: money(fromUnits(lo < 0n ? 0n : lo), c.currency), hi: money(fromUnits(units(c.amount) + units(m)), c.currency), n });
	}

	async function openPicker() {
		error = '';
		try {
			if (!all) [all, accounts] = await Promise.all([ok(client.GET('/rules')), ok(client.GET('/accounts'))]);
			picked = [];
			query = '';
			view = 'picker';
		} catch (err) {
			error = errorText(codeOf(err));
		}
	}
	// Only the account owner's imports can fulfil a charge, so only owned accounts are offered (the API refuses others).
	const writable = $derived(new Set(accounts.filter((a) => a.access === 'owner' && !a.archived).map((a) => a.id)));
	const shown = $derived(
		(all ?? []).filter((r) => writable.has(r.account_id) && `${r.description} ${cat(r.category_id)?.name ?? ''} ${accName(r.account_id)}`.toLocaleLowerCase().includes(query.trim().toLocaleLowerCase()))
	);
	// Linked to another of the caller's merchant rules (unlinked here in this session counts as free).
	const elsewhere = (r: Schemas['RuleOut']) => (r.bank_rule_id && r.bank_rule_id !== rule?.id ? { text: r.bank_merchant ?? '', pattern: r.bank_merchant_pattern } : null);
	function addPicked() {
		for (const r of (all ?? []).filter((r) => picked.includes(r.id))) {
			const c = cat(r.category_id);
			linked.push({ id: r.id, kind: r.kind, description: r.description, amount: r.amount, currency: r.currency, variable: r.variable, freq: r.freq, interval: r.interval, anchor: r.anchor, account_name: accName(r.account_id), category_id: r.category_id, category_name: c?.name, category_icon: c?.icon, category_color: c?.color, match_days: r.match_days, margin: decimal(r.amount_tolerance) });
		}
		view = 'rule';
	}

	// One request: category and the full list of links, all or nothing.
	async function save() {
		error = '';
		const links = linked.map((c) => ({ rule_id: c.id, amount_tolerance: c.margin.trim() ? parseGrouped(c.margin, i18n.lang) : null, match_days: c.match_days }));
		if (linked.some((c, i) => c.margin.trim() && links[i].amount_tolerance === null)) return void (error = t('err.invalid_amount_tolerance'));
		if (links.some((l) => !Number.isInteger(l.match_days) || l.match_days < 0 || l.match_days > 15)) return void (error = t('err.invalid_match_days'));
		// "Nueva regla" for a merchant that already has one: keep its tags and links instead of wiping them
		// (an exact merchant is stored normalised, a pattern as typed)
		const same = rule ?? rules.find((r) => r.pattern === pat && r.merchant === (pat ? name : name.split(/\s+/).join(' ').toLowerCase()));
		for (const c of same?.charges ?? []) if (!rule && !links.some((l) => l.rule_id === c.id)) links.push({ rule_id: c.id, amount_tolerance: c.amount_tolerance ?? null, match_days: c.match_days });
		busy = true;
		try {
			await ok(client.PUT('/bank-import/rules', { body: { merchant: name, pattern: pat, category_id: categoryId || null, tag_ids: same?.tag_ids ?? [], links } }));
			await onsaved();
			dialog.close();
		} catch (err) {
			fail(codeOf(err));
		} finally {
			busy = false;
		}
	}

	async function probe() {
		error = '';
		testing = true;
		const asked = name;
		try {
			const res = await ok(client.GET('/bank-import/rules/preview', { params: { query: { pattern: asked } } }));
			if (asked !== name) return; // edited meanwhile: the answer is for another pattern
			preview = res;
			perr = '';
		} catch (err) {
			if (asked !== name) return;
			preview = null;
			fail(codeOf(err));
		} finally {
			testing = false;
		}
	}

	const btn = 'inline-flex min-h-11 items-center justify-center gap-2 rounded-lg px-4 text-sm font-semibold disabled:opacity-50';
	const outline = `${btn} border border-line`;
	const primary = `${btn} bg-acc text-white`;
	const field = 'min-h-11 w-full rounded-lg border border-line bg-surface2 px-3 text-[15px]';
	const badge = 'inline-flex items-center gap-1 whitespace-nowrap rounded-full px-2 py-0.5 text-xs font-semibold';
	const chip = 'inline-flex shrink-0 items-center gap-1 whitespace-nowrap rounded-full bg-budf/15 px-2 py-0.5 text-xs font-medium text-bud';
</script>

{#snippet head(c: { kind: string; description: string; amount: string; currency: string; variable: boolean; freq: string; anchor: string; category_name?: string | null; category_icon?: string | null; category_color?: string | null; account: string }, extra?: import('svelte').Snippet)}
	{@const Icon = iconFor(c.category_icon)}
	<span class="grid size-10 shrink-0 place-items-center rounded-full text-white" style="background:{c.category_color ?? '#64748b'}"><Icon class="size-5" aria-hidden="true" /></span>
	<span class="min-w-0 flex-1">
		<span class="flex flex-wrap items-center gap-x-1.5 gap-y-1"><span class="text-[15px] font-semibold">{title(c)}</span>{#if c.variable}<span class="rounded-full bg-surface2 px-2 py-0.5 text-xs text-muted">{t('lists.variable')}</span>{/if}</span>
		<span class="block text-xs text-muted">{c.category_name ?? t('entries.no_category')} · {c.account}</span>
		<span class="mt-1 flex flex-wrap items-center gap-1.5"><span class={chip}><CalendarClock class="size-3.5" aria-hidden="true" />{when(c.freq, c.anchor)}</span>{@render extra?.()}</span>
	</span>
	<span class="num shrink-0 text-right font-semibold {c.kind === 'expense' ? 'text-exp' : 'text-inc'}">{money(c.amount, c.currency)}</span>
{/snippet}

{#snippet note(text: string)}
	<p class="flex gap-2 rounded-lg bg-surface2 px-3 py-2 text-xs text-muted"><Info class="mt-0.5 size-4 shrink-0" aria-hidden="true" /><span>{text}</span></p>
{/snippet}

<dialog bind:this={dialog} aria-labelledby="merchant-rule-title" {onclose} onclick={(e) => e.target === dialog && dialog.close()} class="m-auto max-h-[calc(100dvh-2rem)] w-[calc(100%-2rem)] max-w-lg rounded-xl border border-line bg-surface p-0 text-ink shadow-2xl backdrop:bg-scrim open:flex open:flex-col">
	<div class="flex shrink-0 items-center gap-1 px-5 pt-5 pb-2">
		{#if view === 'picker'}<button type="button" class="-ml-3 grid size-11 place-items-center text-muted" aria-label={t('bank.link.back')} onclick={() => (view = 'rule')}><ArrowLeft class="size-5" aria-hidden="true" /></button>{/if}
		<h3 id="merchant-rule-title" class="min-w-0 flex-1 text-lg font-semibold">{view === 'picker' ? t('bank.link.add') : rule ? t('bank.rules.edit_title') : t('bank.rules.new')}</h3>
		<button type="button" class="-mr-2 grid size-11 place-items-center text-muted" aria-label={t('entry.close')} onclick={() => dialog.close()}><X class="size-5" aria-hidden="true" /></button>
	</div>
	<div class="min-h-0 flex-1 space-y-4 overflow-y-auto px-5 py-2">
		{#if view === 'rule'}
			{#if rule}
				<p class="break-all text-sm text-muted {rule.pattern ? 'font-mono' : 'uppercase'}">{rule.merchant}</p>
			{:else}
				<div class="flex flex-col sm:flex-row sm:items-start sm:justify-between sm:gap-3">
					<label class="flex min-h-11 cursor-pointer items-start gap-3 rounded-lg py-1 text-sm"><input type="checkbox" class="mt-0.5 size-5 shrink-0 accent-[var(--acc)]" bind:checked={isPattern} onchange={edited} /><span><span class="font-semibold">{t('bank.pat.toggle')}</span><span class="block text-xs text-muted">{t('bank.pat.toggle_hint')}</span></span></label>
					{#if isPattern}<button type="button" aria-haspopup="dialog" class="ml-8 inline-flex min-h-11 items-center gap-1.5 rounded-lg px-1 text-sm font-semibold text-acct underline-offset-2 hover:underline sm:ml-0 sm:shrink-0" onclick={() => help?.showModal()}><CircleQuestionMark class="size-4" aria-hidden="true" />{t('bank.pat.how')}</button>{/if}
				</div>
			{#if isPattern}
				<div class="flex flex-col gap-1">
					<label for="rule-pattern" class="text-sm font-semibold">{t('bank.pat.label')}</label>
					<div class="flex flex-col gap-2 sm:flex-row sm:items-start">
						<div class="min-w-0 flex-1">
							<input id="rule-pattern" spellcheck="false" autocapitalize="none" autocomplete="off" maxlength="200" class="{field} font-mono {perr ? 'border-2 border-exp' : ''}" bind:value={merchant} oninput={edited} aria-invalid={perr ? 'true' : undefined} aria-describedby={perr ? 'pat-err pat-hint' : 'pat-hint'} />
							{#if perr}<p id="pat-err" role="alert" class="mt-1.5 flex items-start gap-1.5 text-sm font-semibold text-exp"><CircleAlert class="mt-0.5 size-4 shrink-0" aria-hidden="true" /><span>{errorText(perr)}<span class="block text-xs font-normal">{t(`err.${perr}_hint` as Key)}</span></span></p>{/if}
							<p id="pat-hint" class="mt-1.5 text-xs text-muted">{t('bank.pat.hint')} <span class="font-mono">mercado .*norte</span></p>
						</div>
						<button type="button" class="{outline} sm:shrink-0" disabled={!name || !!perr || testing} aria-busy={testing} onclick={probe}><Search class="size-4" aria-hidden="true" />{t('bank.pat.test')}</button>
					</div>
				</div>
				<div role="status">
					{#if preview}
						{@const n = preview.matches.length}
						<section aria-labelledby="pat-res" class="rounded-xl border border-line">
							<div class="flex items-baseline justify-between gap-2 border-b border-line/60 px-3 py-2.5">
								<h4 id="pat-res" class="text-sm font-semibold">{preview.more ? t('bank.pat.count_more', { n: String(n) }) : n === 1 ? t('bank.pat.count_one') : n ? t('bank.pat.count', { n: String(n) }) : t('bank.pat.none')}</h4>
								<span class="text-xs text-muted">{t('bank.pat.all_mails')}</span>
							</div>
							<ul class="divide-y divide-line/60">
								{#each preview.matches.slice(0, SHOWN) as m (m.merchant)}
									<li class="px-3 py-2.5">
										<p class="break-all text-sm font-medium uppercase">{m.merchant}</p>
										<div class="mt-1 flex flex-wrap items-center gap-x-2 gap-y-1">
											<span class="num text-xs text-muted">{m.mails === 1 ? t('bank.pat.mail_one', { at: m.last_at }) : t('bank.pat.mails', { n: String(m.mails), at: m.last_at })}</span>
											{#if m.exact_wins}<span class="{badge} bg-acc/15 text-acct"><Check class="size-3.5" aria-hidden="true" />{t('bank.pat.exact_wins')}</span>{/if}
											{#if m.overlaps}<span class="{badge} bg-amber-500/15 text-amber-600 dark:text-amber-400"><TriangleAlert class="size-3.5" aria-hidden="true" />{t('bank.pat.overlaps')}</span>{/if}
										</div>
										{#if m.exact_wins}<p class="mt-1 text-xs text-muted">{t('bank.pat.exact_note')}</p>{/if}
										{#if m.overlaps}<p class="mt-1 text-xs text-muted">{t('bank.pat.overlap_note')}</p>{/if}
									</li>
								{/each}
							</ul>
							{#if n > SHOWN}<p class="border-t border-line/60 px-3 py-2.5 text-sm text-muted">{t('bank.pat.more', { n: String(n - SHOWN) + (preview.more ? '+' : '') })}</p>{/if}
						</section>
					{/if}
				</div>
			{:else}
				<label class="flex flex-col gap-1 text-sm font-semibold">{t('bank.rules.merchant')}<input class="{field} font-normal" maxlength="200" placeholder={t('bank.rules.merchant_placeholder')} bind:value={merchant} /><span class="text-xs font-normal text-muted">{t('bank.rules.merchant_hint')}</span></label>
			{/if}
			{/if}
			<label class="flex flex-col gap-1 text-sm font-semibold">{t('bank.rules.category')}
				<select class="{field} font-normal" bind:value={categoryId}>
					<option value="">{t('bank.dry.uncategorised')}</option>
					{#each categories.filter((c) => !c.archived) as c (c.id)}<option value={c.id}>{c.name}</option>{/each}
				</select>
			</label>
			<div>
				<div class="mb-2 flex items-baseline justify-between gap-2">
					<p class="text-xs font-semibold uppercase tracking-wide text-muted">{t('bank.link.section')}</p>
					{#if linked.length}<span class="text-xs text-muted">{linked.length === 1 ? t('bank.link.count_one') : t('bank.link.count', { n: String(linked.length) })}</span>{/if}
				</div>
				{#if linked.length}
					<ul class="space-y-3">
						{#each linked as c, i (c.id)}
							<li class="rounded-xl border border-line p-3">
								<div class="flex items-start gap-3">{@render head({ ...c, account: c.account_name })}</div>
								<div class="mt-3 grid grid-cols-2 gap-2">
									<label class="text-sm"><span class="mb-1 block text-xs text-muted">{t('rule.amount_margin')}</span><span class="relative block"><span class="num pointer-events-none absolute left-3 top-1/2 -translate-y-1/2 text-muted">{currencySymbol(c.currency)}</span><input aria-label={t('bank.link.margin_of', { name: title(c) })} inputmode="decimal" placeholder="—" class="num {field} pl-7" bind:value={linked[i].margin} onblur={() => regroup(linked[i])} /></span></label>
									<label class="text-sm"><span class="mb-1 block text-xs text-muted">{t('rule.match_days')}</span><span class="relative block"><input aria-label={t('bank.link.days_of', { name: title(c) })} type="number" min="0" max="15" class="num {field} pr-14" bind:value={linked[i].match_days} /><span class="pointer-events-none absolute right-3 top-1/2 -translate-y-1/2 text-xs text-muted">{t('bank.link.days_suffix')}</span></span></label>
								</div>
								<p class="num mt-2 text-xs text-muted">{range(c)}</p>
								<div class="mt-1 flex justify-end"><button type="button" class="inline-flex min-h-11 items-center gap-1.5 rounded-lg px-3 text-sm font-semibold text-exp" aria-label={t('bank.link.unlink_of', { name: title(c) })} onclick={() => linked.splice(i, 1)}><Unlink class="size-4" aria-hidden="true" />{t('bank.link.unlink')}</button></div>
							</li>
						{/each}
					</ul>
				{:else}
					<div class="rounded-xl border border-dashed border-line px-4 py-5 text-center">
						<span class="mx-auto mb-2 grid size-10 place-items-center rounded-lg bg-surface2 text-acc"><Link class="size-5" aria-hidden="true" /></span>
						<p class="text-sm font-semibold">{t('bank.link.empty_title')}</p>
						<p class="mt-1 text-xs text-muted">{t('bank.link.empty_body')}</p>
					</div>
				{/if}
				<button type="button" class="{outline} mt-3 w-full" onclick={openPicker}><Link class="size-4" aria-hidden="true" />{t('bank.link.add')}</button>
			</div>
			{@render note(t('bank.link.help'))}
		{:else}
			<p class="text-sm text-muted">{t('bank.link.lead_a')}<span class="break-words font-medium text-ink {pat ? 'font-mono' : 'uppercase'}">{name}</span>{t('bank.link.lead_b')}</p>
			<label class="relative block"><span class="sr-only">{t('bank.link.search')}</span><span class="absolute left-3 top-1/2 -translate-y-1/2 text-muted"><Search class="size-4" aria-hidden="true" /></span><input type="search" placeholder={t('bank.link.search_placeholder')} class="min-h-11 w-full rounded-lg border border-line bg-surface2 pl-9 pr-3 text-[15px]" bind:value={query} /></label>
			{#each [['expense', t('bank.link.expenses')], ['income', t('bank.link.incomes')]] as [kind, label] (kind)}
				{@const rows = shown.filter((r) => r.kind === kind)}
				{#if rows.length}
					<section>
						<h4 class="flex items-baseline justify-between px-1 pb-1.5 pt-1 text-sm text-muted"><span>{label}</span><span class="num">{rows.length}</span></h4>
						<ul class="divide-y divide-line/60 overflow-hidden rounded-xl border border-line/60">
							{#each rows as r (r.id)}
								{@const here = linked.some((l) => l.id === r.id)}
								{@const other = here ? null : elsewhere(r)}
								{@const c = cat(r.category_id)}
								<li>
									<label class="flex min-h-14 items-start gap-3 px-3 py-2.5 {here || other ? 'opacity-60' : 'cursor-pointer hover:bg-surface2'}">
										<input type="checkbox" class="mt-3 size-5 shrink-0 accent-[var(--acc)]" disabled={here || !!other} checked={picked.includes(r.id)} aria-label={title({ description: r.description, category_name: c?.name })} onchange={(e) => (picked = e.currentTarget.checked ? [...picked, r.id] : picked.filter((p) => p !== r.id))} />
										{#snippet state()}
											{#if here}<span class="inline-flex items-center gap-1 text-xs font-medium text-muted"><Check class="size-3.5" aria-hidden="true" />{t('bank.link.here')}</span>
											{:else if other}<span class="inline-flex max-w-full items-center gap-1 text-xs font-medium text-muted"><Lock class="size-3.5 shrink-0" aria-hidden="true" /><span class="truncate {other.pattern ? 'font-mono' : ''}">{t('bank.link.other', { merchant: other.pattern ? other.text : other.text.toUpperCase() })}</span></span>{/if}
										{/snippet}
										{@render head({ ...r, category_name: c?.name, category_icon: c?.icon, category_color: c?.color, account: accName(r.account_id) }, state)}
									</label>
								</li>
							{/each}
						</ul>
					</section>
				{/if}
			{/each}
			{#if !shown.length}<p class="text-sm text-muted">{t('bank.link.none')}</p>{/if}
			{@render note(t('bank.link.kind_note'))}
		{/if}
		{#if error}<p role="alert" class="text-sm text-exp">{error}</p>{/if}
	</div>
	<div class="flex shrink-0 flex-col-reverse gap-2 border-t border-line/60 px-5 py-4 sm:flex-row sm:justify-end">
		{#if view === 'rule'}
			<button type="button" class={outline} onclick={() => dialog.close()}>{t('common.cancel')}</button>
			<button type="button" class={primary} disabled={busy || !name || !!perr || (!categoryId && !rule?.tag_ids.length)} aria-busy={busy} onclick={save}><Busy {busy} label={t('common.saving')}>{rule ? t('common.save') : t('bank.rules.create')}</Busy></button>
		{:else}
			<button type="button" class={outline} onclick={() => (view = 'rule')}>{t('common.cancel')}</button>
			<button type="button" class={primary} disabled={!picked.length} onclick={addPicked}><Link class="size-4" aria-hidden="true" />{picked.length === 1 ? t('bank.link.confirm_one') : t('bank.link.confirm', { n: String(picked.length) })}</button>
		{/if}
	</div>
</dialog>

<dialog bind:this={help} aria-labelledby="pat-help-title" class="m-auto h-full max-h-none w-full max-w-none bg-surface p-0 text-ink backdrop:bg-scrim open:flex open:flex-col lg:h-auto lg:max-h-[calc(100dvh-2rem)] lg:max-w-xl lg:rounded-xl lg:border lg:border-line lg:shadow-2xl">
	<div class="flex shrink-0 items-center gap-1 border-b border-line/60 px-5 pt-4 pb-3 lg:border-0 lg:pt-5 lg:pb-2">
		<h2 id="pat-help-title" class="min-w-0 flex-1 text-lg font-semibold">{t('bank.pat.help_title')}</h2>
		<button type="button" class="-mr-2 grid size-11 place-items-center text-muted" aria-label={t('bank.pat.help_close')} onclick={() => help?.close()}><X class="size-5" aria-hidden="true" /></button>
	</div>
	<div class="min-h-0 flex-1 space-y-5 overflow-y-auto px-5 py-4">
		{#snippet h(text: string)}<h3 class="text-xs font-semibold uppercase tracking-wide text-muted">{text}</h3>{/snippet}
		{#snippet code(text: string)}<code class="rounded bg-surface2 px-1.5 py-0.5 font-mono text-[13px]">{text}</code>{/snippet}
		<section class="space-y-2">{@render h(t('bank.pat.h_what'))}<p class="text-sm">{t('bank.pat.what')}</p></section>
		<section class="space-y-2">{@render h(t('bank.pat.h_how'))}<ul class="list-disc space-y-1 pl-5 text-sm"><li>{t('bank.pat.how1')}</li><li>{t('bank.pat.how2')}</li><li>{t('bank.pat.how3')}</li></ul></section>
		<section class="space-y-2">
			{@render h(t('bank.pat.h_cheat'))}
			<table class="w-full text-sm">
				<caption class="sr-only">{t('bank.pat.cheat_caption')}</caption>
				<thead class="sr-only"><tr><th>{t('bank.pat.cheat_symbol')}</th><th>{t('bank.pat.cheat_means')}</th></tr></thead>
				<tbody class="divide-y divide-line/60 rounded-xl border border-line">
					{#each CHEAT as [sym, key] (sym)}<tr><td class="w-32 px-3 py-2 align-top">{@render code(sym)}</td><td class="px-3 py-2">{t(key)}</td></tr>{/each}
				</tbody>
			</table>
		</section>
		<section class="space-y-2">
			{@render h(t('bank.pat.h_examples'))}
			{#each EXAMPLES as [rx, cases] (rx)}
				<div class="rounded-xl border border-line p-3">
					<p>{@render code(rx)}</p>
					<ul class="mt-2 space-y-1.5">
						{#each cases as [text, yes] (text)}
							<li class="flex flex-wrap items-start justify-between gap-x-3 gap-y-0.5">
								<span class="min-w-0 break-all text-sm uppercase">{text}</span>
								{#if yes}<span class="inline-flex shrink-0 items-center gap-1 text-xs font-semibold text-inc"><Check class="size-3.5" aria-hidden="true" />{t('bank.pat.match')}</span>
								{:else}<span class="inline-flex shrink-0 items-center gap-1 text-xs font-semibold text-exp"><CircleX class="size-3.5" aria-hidden="true" />{t('bank.pat.no_match')}</span>{/if}
							</li>
						{/each}
					</ul>
				</div>
			{/each}
		</section>
		<section class="space-y-2">{@render h(t('bank.pat.h_priority'))}<ul class="list-disc space-y-1 pl-5 text-sm"><li>{t('bank.pat.p1')}</li><li>{t('bank.pat.p2')}</li><li>{t('bank.pat.p3')}</li></ul></section>
		<section class="space-y-2">{@render h(t('bank.pat.h_limits'))}<ul class="list-disc space-y-1 pl-5 text-sm"><li>{t('bank.pat.l1')}</li><li>{t('bank.pat.l2')}</li><li>{t('bank.pat.l3')}</li></ul></section>
		<p class="flex gap-2 rounded-lg bg-surface2 px-3 py-2 text-xs text-muted"><Lightbulb class="mt-0.5 size-4 shrink-0" aria-hidden="true" /><span><strong>{t('bank.pat.tip_label')}</strong> {t('bank.pat.tip')}</span></p>
	</div>
	<div class="flex shrink-0 border-t border-line/60 px-5 py-4 sm:justify-end"><button type="button" class="{primary} w-full sm:w-auto" onclick={() => help?.close()}>{t('bank.pat.help_ok')}</button></div>
</dialog>
