<script lang="ts">
	import Busy from '#lib/ui/Busy.svelte';
	import Loader from '#lib/ui/Loader.svelte';
	import { ArrowLeftRight, Ban, Check, CircleAlert, CircleCheck, CreditCard, Eye, Link, Mail, Pencil, Plus, Sparkles, TriangleAlert, Wallet, WandSparkles, X } from '@lucide/svelte';
	import { client, codeOf, ok, type Schemas } from '#lib/api.ts';
	import { errorText, i18n, t, type Key } from '#lib/i18n.svelte.ts';
	import { formatMoney, fromUnits, parseKeypad, rate, units, unsigned } from '#lib/money.ts';
	import { panelRequest, period, rangeQuery, setRange } from '#lib/period.svelte.ts';
	import { loadSummary, summary } from '#lib/summary.svelte.ts';
	import { iconFor } from '#lib/categoryIcons.ts';
	import CategoryGrid from '#lib/ui/CategoryGrid.svelte';
	import Shell from '#lib/ui/Shell.svelte';
	import Tabs from '#lib/ui/Tabs.svelte';
	import LinkDialog from './LinkDialog.svelte';
	import IgnoreRuleDialog from './IgnoreRuleDialog.svelte';

	let entries = $state<Schemas['EntryOut'][]>([]),
		categories = $state<Schemas['CategoryOut'][]>([]),
		accounts = $state<Schemas['AccountOut'][]>([]),
		categoryIds = $state<Record<string, string>>({}),
		accepting = $state(new Set<string>()),
		changing = $state(new Set<string>()),
		selected = $state<Schemas['EntryOut']>(),
		error = $state(''),
		actionError = $state(''),
		loading = $state(true);
	type Item = Schemas['ReviewItem'];
	// A constant: load() runs in an effect, and reading the state object there would re-run it on every write.
	const QUEUES = ['pending', 'unparsed', 'unmapped', 'ambiguous', 'ignored', 'before'] as const;
	let tab = $state('revisar'),
		source = $state<Schemas['SourceOut']>(),
		hints = $state<Schemas['BankHintOut'][]>([]),
		queues = $state<Record<(typeof QUEUES)[number], Item[]>>({ pending: [], unparsed: [], unmapped: [], ambiguous: [], ignored: [], before: [] }),
		notice = $state(''),
		full = $state<Record<string, { loading: boolean; text?: string; cut?: boolean; error?: string }>>({}),
		always = $state<Record<string, boolean>>({}),
		formats = $state<Schemas['PatternOut'][]>([]),
		assistant = $state<Schemas['LlmOut']>(),
		viewing = $state<string | null>(null), // id of the failing pattern whose emails the list is narrowed to
		busyMail = $state(''),
		target = $state<Item>(),
		accountId = $state(''),
		form = $state({ kind: 'expense', amount: '', description: '', categoryId: '' }),
		formError = $state('');
	let assignDialog: HTMLDialogElement, createDialog: HTMLDialogElement;
	let ignoreItem = $state<string>();
	const field = 'min-h-11 rounded-lg border border-line bg-surface px-3 text-sm font-normal';
	const bigBtn = 'inline-flex min-h-11 items-center gap-1.5 whitespace-nowrap rounded-lg px-3 text-sm font-semibold disabled:opacity-50';

	const bankEntry = $derived(new Map(queues.pending.flatMap((item) => (item.entry ? [[item.entry.id, item] as const] : []))));
	// A bank entry whose category the user changed: the moment to offer the rule.
	const teaches = (entry: Schemas['EntryOut']) => bankEntry.has(entry.id) && !!categoryIds[entry.id] && categoryIds[entry.id] !== (entry.category?.id ?? '');
	// A mail in another currency than its mapped account (or in one no account can have, like GBP, and not mapped yet):
	// the user types what the bank charged in the account's currency (no plain "assign" for these).
	const ACCOUNT_CURRENCIES = ['CRC', 'USD', 'EUR'];
	const isForeign = (i: Item) => !!i.currency && !ACCOUNT_CURRENCIES.includes(i.currency);
	const fxItems = $derived(queues.unmapped.filter((i) => (i.wait_reason === 'currency_mismatch' && i.target) || (i.wait_reason === 'unmapped' && isForeign(i))));
	let fxAmount = $state<Record<string, string>>({}), fxAccount = $state<Record<string, string>>({});
	const ownAccounts = $derived(accounts.filter((a) => a.access === 'owner' && !a.archived));
	const hintOf = (i: Item) => hints.find((h) => h.label === i.bank && h.hint === i.hint && h.digits === i.digits && h.currency === i.currency);
	const sameCard = (i: Item) => {
		const ids = new Set(hints.filter((h) => h.label === i.bank && h.hint === i.hint && h.digits === i.digits).flatMap((h) => (h.account_id ? [h.account_id] : [])));
		const rec = hintOf(i)?.suggested_account_id;
		if (rec) ids.add(rec);
		return ownAccounts.filter((a) => ids.has(a.id));
	};
	// Mapped: its target. Unmapped: the picked account (preselected with the recommended one), 'new' = a USD account.
	const fxPick = (i: Item) => i.target?.id ?? fxAccount[i.id] ?? hintOf(i)?.suggested_account_id ?? '';
	const fxCurrency = (i: Item) => i.target?.currency ?? (fxPick(i) === 'new' ? 'USD' : ownAccounts.find((a) => a.id === fxPick(i))?.currency) ?? 'USD';
	// The reference-rate amount in the account's currency is only a prefill: it is typed over, and still needs the confirm click.
	const fxSuggestion = (i: Item) => i.suggestions.find((s) => s.currency === fxCurrency(i));
	const fxText = (i: Item) => fxAmount[i.id] ?? (fxSuggestion(i) && (i18n.lang === 'es' ? fxSuggestion(i)!.amount.replace('.', ',') : fxSuggestion(i)!.amount)) ?? '';
	const fxCharged = (i: Item) => parseKeypad(fxText(i), 2);
	const fxValid = (i: Item) => {
		const c = fxCharged(i);
		return !!fxPick(i) && !!c && units(c) > 0n;
	};
	const fxRate = (i: Item) => {
		const c = fxCharged(i), r = c && i.amount ? rate(c, i.amount) : null;
		return r && (i18n.lang === 'es' ? r.replace('.', ',') : r);
	};
	async function createFx(i: Item) {
		let account = fxPick(i);
		const done = await act(i.id, async () => {
			if (!i.target) {
				if (account === 'new') {
					const created = await ok(client.POST('/accounts', { body: { name: `${i.bank} ····${i.digits} USD`, currency: 'USD', type: i.hint === 'account' ? 'bank' : 'card', initial_balance: '0' } }));
					account = created.id;
					fxAccount[i.id] = created.id;
				}
				await ok(client.POST('/review/bank/{id}/assign-account', { params: { path: { id: i.id } }, body: { account_id: account } }));
			}
			await ok(client.POST('/review/bank/{id}/create-entry', { params: { path: { id: i.id } }, body: { account_id: account, kind: i.kind === 'income' ? 'income' : 'expense', amount: fxCharged(i)! } }));
		});
		return done;
	}
	const groups = $derived(Object.values(Object.groupBy(queues.unmapped.filter((i) => !fxItems.includes(i)), (i) => `${i.bank}|${i.hint}|${i.digits}|${i.currency}`)) as Item[][]);
	const IGNORED = new Set(['advisory', 'otp', 'receipt', 'security', 'statement', 'wallet', 'rejected', 'sinpe_rejected', 'mirror', 'servicing', 'service', 'upsell']);
	// Ids of removed templates (stored rows keep them); live ids without a label here, and user patterns, stay 'other'.
	const RETIRED = new Set(['sinpe_in', 'sinpe_out', 'transfer_in', 'transfer_out', 'account', 'account_credit', 'account_debit', 'card_payment']);
	// The API returns the template id ("bac.sinpe.rejected"); the words live here so they are translated.
	const ign = (item: Item) => {
		const k = (item.template ?? '').split('.').slice(1).join('_');
		return IGNORED.has(k) ? k : RETIRED.has(k) ? 'retired' : 'other';
	};
	const ignTitle = (item: Item) => `${item.bank ?? ''} · ${t(`rq.ign.${ign(item)}.t` as Key)}`.replace(/^ · /, '');
	const ignReason = (item: Item) => t('rq.reason', { reason: t(item.reason === 'private_ignore_rule' ? 'rules.private_ignore.reason' : `rq.ign.${ign(item)}.r` as Key) });
	const hintName = (i: Item) => `${i.hint === 'account' ? t('bank.acc.account') : t('bank.acc.card')} ····${i.digits}`;
	const amountOf = (i: Item) => (i.amount && i.currency ? formatMoney(i.amount, i.currency, i18n.lang) : '');
	const day = (d?: string | null) => (d ? `${d.slice(8, 10)}/${d.slice(5, 7)}/${d.slice(2, 4)}` : '');
	const directionOf = (i: Item) => (i.direction ? t(`rq.dir.${i.direction}` as Key) : '');
	// Mails of one group share a currency; the sum is exact, in BigInt units.
	const totalOf = (g: Item[]) => (g[0].currency ? formatMoney(fromUnits(g.reduce((n, i) => n + units(i.amount ?? '0'), 0n)), g[0].currency, i18n.lang) : '');
	// Newest first, as the queue is ordered.
	const spanOf = (g: Item[]) => t('rq.group_span', { from: (g.at(-1)!.occurred ?? '').split(' ')[0], to: (g[0].occurred ?? '').split(' ')[0], total: totalOf(g) });
	// "Ver correo completo": read from the mailbox on demand and dropped again on hide; the server keeps nothing either.
	async function toggleFull(item: Item) {
		if (full[item.id]) return void delete full[item.id];
		full[item.id] = { loading: true };
		try {
			const r = await ok(client.GET('/review/bank/{id}/full-text', { params: { path: { id: item.id } } }));
			if (full[item.id]) full[item.id] = r.code ? { loading: false, error: t(`rq.full.${r.code}` as Key) } : { loading: false, text: r.text ?? '', cut: r.truncated };
		} catch (err) {
			if (full[item.id]) full[item.id] = { loading: false, error: errorText(codeOf(err)) };
		}
	}
	async function discardAll() {
		if (!confirm(t('rq.discard_all_confirm'))) return;
		await act('all', () => ok(client.POST('/review/bank/dismiss-ignored')));
	}
	const writable = (entry: Schemas['EntryOut']) => accounts.some((a) => a.id === entry.account_id && a.access !== 'view');
	// The entries you can act on come first; view-only ones follow under their own heading.
	const pending = (list: Schemas['EntryOut'][]) => list.filter((entry) => entry.review_state !== 'none').sort((a, b) => Number(writable(b)) - Number(writable(a)));
	const reviewed = $derived(pending(entries));
	const dateOrTime = (entry: Schemas['EntryOut']) => entry.time_known ? entry.when : entry.when.split(' ')[0];
	const money = (entry: Schemas['EntryOut']) => formatMoney(unsigned(entry.amount), entry.currency, i18n.lang);
	const kindLabel = (entry: Schemas['EntryOut']) => entry.kind === 'transfer' ? t('lists.transfer') : t(entry.kind === 'expense' ? 'review.kind_expense' : 'review.kind_income');
	// A recurring transfer's occurrence waits here too (same count as in Planificación): shown as "From › To", accepted through its own endpoint.
	function transferRoute(entry: Schemas['EntryOut']) {
		const pair = entries.find((x) => x.id === entry.transfer_pair_id);
		const [from, to] = entry.amount.startsWith('-') ? [entry, pair] : [pair, entry];
		const name = (e?: Schemas['EntryOut']) => accounts.find((a) => a.id === e?.account_id)?.name ?? '?';
		return `${name(from)} › ${name(to)}`;
	}
	// What the badge counts: view-only accounts can be listed but not acted on. The server's counts come with the summary (absent in an old cached one).
	const actionable = $derived(reviewed.filter(writable));
	const viewOnlyFirst = $derived(reviewed.find((entry) => !writable(entry))?.id);
	const more = $derived(summary.data?.review);
	const categoriesFor = (entry: Schemas['EntryOut']) => categories.filter((category) => category.kind === entry.kind && !category.archived && !category.system);
	const categoryFor = (entry: Schemas['EntryOut']) => categories.find((category) => category.id === (categoryIds[entry.id] || entry.category?.id));
	const accountFor = (entry: Schemas['EntryOut']) => accounts.find((account) => account.id === entry.account_id);
	function change(entry: Schemas['EntryOut']) {
		changing = new Set(changing).add(entry.id);
	}
	function next() {
		const index = reviewed.findIndex((entry) => entry.id === selected?.id);
		selected = reviewed[index + 1] ?? reviewed[0];
	}

	async function loadBank() {
		const names = QUEUES;
		const [src, pats, llm, hs, ...lists] = await Promise.all([
			ok(client.GET('/bank-import/source')),
			ok(client.GET('/bank-import/patterns')),
			ok(client.GET('/me/llm')),
			ok(client.GET('/bank-import/hints')),
			...names.map((q) => ok(client.GET('/review/bank', { params: { query: { tab: q } } })))
		]);
		source = src;
		// Only the caller's own mails are flagged, and only a pattern still enabled can be failing them.
		formats = pats.filter((p) => p.failing > 0 && !p.disabled);
		assistant = llm;
		hints = hs;
		names.forEach((q, i) => (queues[q] = lists[i]));
		// the card says why the import could not link it by itself
		const flagged = queues.ambiguous.filter(linkable);
		const outs = await Promise.all(flagged.map((i) => ok(client.GET('/review/bank/{id}/link-candidates', { params: { path: { id: i.id } } })).catch(() => null)));
		reasons = Object.fromEntries(flagged.map((i, n) => [i.id, outs[n]?.reason ?? null]));
	}

	let latest = 0;
	async function load(quiet = false) {
		if (!period.month && !period.from) return;
		const mine = ++latest;
		loading = !quiet;
		try {
			const [all, cats, listedAccounts] = await Promise.all([
				ok(client.GET('/entries', { params: { query: rangeQuery() } })),
				ok(client.GET('/categories')),
				ok(client.GET('/accounts')),
				loadBank()
			]);
			if (mine !== latest) return;
			entries = all;
			categories = cats;
			accounts = listedAccounts;
			categoryIds = Object.fromEntries(all.map((entry) => [entry.id, entry.category?.id ?? '']));
			selected = all.find((entry) => entry.id === selected?.id) ?? pending(all)[0];
			error = '';
		} catch (err) {
			if (mine === latest) error = errorText(codeOf(err));
		} finally {
			if (mine === latest) loading = false;
		}
	}
	$effect(() => {
		void load();
	});

	async function disableFormat(p: Schemas['PatternOut']) {
		actionError = '';
		try {
			await ok(client.PATCH('/bank-import/patterns/{id}', { params: { path: { id: p.id } }, body: { disabled: true } }));
			await Promise.all([loadBank(), loadSummary()]);
		} catch (err) {
			actionError = errorText(codeOf(err));
		}
	}

	async function accept(entry: Schemas['EntryOut']) {
		if (!writable(entry) || accepting.has(entry.id)) return;
		const next = new Set(accepting).add(entry.id);
		accepting = next;
		actionError = '';
		const categoryId = categoryIds[entry.id] ?? '';
		try {
			if (entry.kind === 'transfer') await ok(client.PATCH('/transfers/{id}', { params: { path: { id: entry.id } }, body: {} }));
			else await ok(client.PATCH('/entries/{id}', {
				params: { path: { id: entry.id } },
				body: { review_state: 'none', ...(categoryId !== (entry.category?.id ?? '') ? { category_id: categoryId || null } : {}), ...(teaches(entry) && always[entry.id] !== false ? { apply_always: true } : {}) }
			}));
			entries = entries.filter((item) => item.id !== entry.id);
			selected = reviewed.find((item) => item.id !== entry.id);
			await Promise.all([loadSummary(), loadBank()]);
		} catch (err) {
			actionError = errorText(codeOf(err));
		} finally {
			const done = new Set(accepting);
			done.delete(entry.id);
			accepting = done;
		}
	}

	async function refresh() {
		await Promise.all([loadSummary(), load(true)]);
	}
	async function ignoreSaved(out: Schemas['SavedIgnore']) {
		notice = out.disabled
			? t('rules.private_ignore.disabled')
			: t(out.moved ? 'rules.private_ignore.moved' : 'rules.private_ignore.saved', { n: String(out.moved) });
		try {
			await Promise.all([loadBank(), loadSummary()]); // the moved mails leave the tab and the badge
		} catch (err) {
			actionError = errorText(codeOf(err));
		}
	}
	// A failed action is shown next to it (`onerr`: the dialog or the page strip), never in place of the page.
	async function act(id: string, run: () => Promise<unknown>, onerr = (m: string) => (actionError = m)) {
		busyMail = id;
		actionError = '';
		notice = '';
		try {
			await run();
			await refresh();
			return true;
		} catch (err) {
			onerr(errorText(codeOf(err)));
			return false;
		} finally {
			busyMail = '';
		}
	}
	// "Ligar a cobro planificado": only a waiting possible duplicate; the toast's Deshacer puts it back.
	const linkable = (i: Item) => i.flag === 'posible_duplicado' && !i.entry;
	let linking = $state<Item>(),
		reasons = $state<Record<string, Schemas['LinkReason'] | null>>({}),
		toast = $state<{ id: string; text: string }>();
	let toastTimer: ReturnType<typeof setTimeout> | undefined;
	const whole = (amount: string, currency: string) => formatMoney(amount, currency, i18n.lang, amount.endsWith('.00') ? 0 : 2);
	function reasonText(i: Item) {
		const r = reasons[i.id];
		if (!r) return '';
		if (r.code === 'tie') return t('rq.link.why_tie', { n: String(r.count) });
		return t('rq.link.why_margin', { rule: r.rule ?? '', min: whole(r.min ?? '0', i.currency ?? 'CRC'), max: whole(r.max ?? '0', i.currency ?? 'CRC') });
	}
	async function linked(id: string, c: Schemas['LinkCandidate']) {
		clearTimeout(toastTimer);
		toast = { id, text: t('rq.link.done', { name: c.description, date: day(c.occurrence_date) }) };
		toastTimer = setTimeout(() => (toast = undefined), 10_000);
		await refresh();
	}
	async function undo() {
		if (!toast) return;
		const id = toast.id;
		clearTimeout(toastTimer);
		toast = undefined;
		await act(id, () => ok(client.POST('/review/bank/{id}/unlink', { params: { path: { id } } })));
	}
	const dismiss = (item: Item) => act(item.id, () => ok(client.POST('/review/bank/{id}/dismiss', { params: { path: { id: item.id } } })));

	const mailAccounts = (item: Item) => accounts.filter((a) => a.access !== 'view' && !a.archived && (!item.currency || a.currency === item.currency));
	const sameCurrency = (item: Item) => accounts.filter((a) => a.access !== 'view' && !a.archived && a.currency === item.currency);
	function openAssign(item: Item) {
		target = item;
		accountId = sameCurrency(item)[0]?.id ?? '';
		formError = '';
		assignDialog.showModal();
	}
	async function assign(e: SubmitEvent) {
		e.preventDefault();
		if (!target || !accountId) return;
		const id = target.id;
		formError = '';
		const out = { n: 0 };
		if (await act(id, async () => (out.n = (await ok(client.POST('/review/bank/{id}/assign-account', { params: { path: { id } }, body: { account_id: accountId } }))).entries_created), (m) => (formError = m))) {
			assignDialog.close();
			notice = out.n > 0 ? t('rq.assigned_n', { n: String(out.n) }) : t('rq.assigned_none', { date: day(source?.book_from) });
		}
	}
	async function createAccount() {
		const item = target;
		if (!item?.currency) return;
		try {
			const created = await ok(client.POST('/accounts', { body: { name: `${item.bank} ····${item.digits} ${item.currency}`, currency: item.currency, type: item.hint === 'account' ? 'bank' : 'card' } }));
			accounts = await ok(client.GET('/accounts'));
			accountId = created.id;
		} catch (err) {
			formError = errorText(codeOf(err));
		}
	}

	function openCreate(item: Item) {
		target = item;
		accountId = mailAccounts(item)[0]?.id ?? '';
		form = { kind: item.kind === 'income' ? 'income' : 'expense', amount: item.amount ?? '', description: item.merchant ?? '', categoryId: '' };
		formError = '';
		createDialog.showModal();
	}
	async function create(e: SubmitEvent) {
		e.preventDefault();
		if (!target) return;
		const id = target.id;
		formError = '';
		try {
			await ok(client.POST('/review/bank/{id}/create-entry', { params: { path: { id } }, body: { account_id: accountId, kind: form.kind, amount: form.amount, description: form.description || null, category_id: form.categoryId || null } }));
			createDialog.close();
			await refresh();
		} catch (err) {
			formError = errorText(codeOf(err));
		}
	}
	// "See the emails": only those the failing pattern read before (their template id is `user:<domain>:<hash>`).
	const viewed = $derived(formats.find((p) => p.id === viewing));
	const unparsed = $derived(viewed ? queues.unparsed.filter((i) => i.template === viewed.template) : queues.unparsed);
	const panelFormat = $derived(viewed ?? formats[0]);
	const usesModel = $derived(assistant?.active === 'compatible' ? assistant.endpoint_model : assistant?.model);
	const formCategories = $derived(categories.filter((c) => c.kind === form.kind && !c.archived && !c.system));
	const tabs = $derived<[string, string][]>([
		['revisar', t('rq.tab_review', { n: String(actionable.length) })],
		['sin', t('rq.tab_unparsed', { n: String(queues.unparsed.length) })],
		['cuenta', t('rq.tab_unmapped', { n: String(queues.unmapped.length) })],
		['decidir', t('rq.tab_decide', { n: String(queues.ambiguous.length) })],
		['ignorados', t('rq.tab_ignored', { n: String(queues.ignored.length) })]
	]);
	const FLAGS = ['posible_duplicado', 'alerta_ambigua_tardia', 'pago_tarjeta_doble'], WAITS = ['ambiguous_accounts', 'ambiguous_mirror', 'unpaired_transfer', 'currency_mismatch'];
	const flagText = (item: Item) => t((item.flag && FLAGS.includes(item.flag) ? `rq.flag.${item.flag}` : item.wait_reason && WAITS.includes(item.wait_reason) ? `rq.wait.${item.wait_reason}` : 'rq.wait.other') as Key);
	const lastErr = (code: string) => t((code === 'auth_failed' || code === 'no_password' ? `bank.lasterr.${code}` : 'bank.lasterr.mail_fetch') as Key);
</script>

{#snippet rule(entry: Schemas['EntryOut'])}
	{#if teaches(entry)}
		<label class="mt-3 flex min-h-11 items-center gap-3 text-sm"><input type="checkbox" class="size-5 accent-[var(--acc)]" checked={always[entry.id] !== false} onchange={(e) => (always[entry.id] = e.currentTarget.checked)} /><span>{t('rq.always', { merchant: bankEntry.get(entry.id)?.merchant ?? '' })}</span></label>
	{/if}
{/snippet}
{#snippet fullMail(item: Item)}
	<button type="button" class="{bigBtn} text-muted" aria-expanded={!!full[item.id]} onclick={() => toggleFull(item)}><Mail class="size-4" aria-hidden="true" />{t(full[item.id] ? 'rq.full_hide' : 'rq.full')}</button>
{/snippet}
{#snippet fullPanel(item: Item)}
	{#if full[item.id]}
		<div class="mt-2 rounded-lg bg-surface2 p-3 text-sm" data-testid="full-mail">
			{#if full[item.id].loading}<Loader size="sm" label={t('rq.full_loading')} />
			{:else if full[item.id].error}<p role="alert" class="text-exp">{full[item.id].error}</p>
			{:else}
				<p class="whitespace-pre-wrap break-words">{full[item.id].text}</p>
				<p class="mt-2 text-xs text-muted">{t('rq.full_note')}{full[item.id].cut ? ` ${t('rq.full_cut')}` : ''}</p>
			{/if}
		</div>
	{/if}
{/snippet}
{#snippet beforeList(waits: (i: Item) => boolean)}
	{@const rows = queues.before.filter(waits)}
	{#if rows.length}
		<details class="mx-2 mt-4 rounded-xl border border-line/60 bg-surface" data-testid="rq-before">
			<summary class="min-h-11 cursor-pointer px-4 py-3 text-sm font-semibold text-muted">{t('rq.before', { date: day(source?.book_from) })} · {rows.length}</summary>
			<ul class="divide-y divide-line/60">
				{#each rows as item (item.id)}{@render mailRow(item, `${item.merchant ?? item.bank ?? ''} ${amountOf(item)}`.trim(), item.hint ? hintName(item) : '', Mail, 'create')}{/each}
			</ul>
		</details>
	{/if}
{/snippet}
{#snippet mailRow(item: Item, title: string, sub: string, icon: typeof Mail, actions: 'create' | 'both' | 'none')}
	{@const Icon = icon}
	<li class="px-4 py-3">
		<div class="flex items-start gap-3">
			<span class="grid size-10 shrink-0 place-items-center rounded-full bg-surface2 text-muted"><Icon class="size-5" aria-hidden="true" /></span>
			<div class="min-w-0 flex-1">
				<p class="truncate text-[15px] font-semibold">{title}</p>
				{#if sub}<p class="text-sm text-muted">{sub}</p>{/if}
				{#if linkable(item) && reasonText(item)}<p class="mt-0.5 flex items-start gap-1.5 text-xs text-muted" data-testid="link-reason"><Link class="mt-0.5 size-3.5 shrink-0" aria-hidden="true" /><span>{reasonText(item)}</span></p>{/if}
				{#if directionOf(item)}<p class="mt-0.5 text-sm font-semibold" data-testid="direction">{directionOf(item)}</p>{/if}
				<p class="num mt-0.5 truncate text-xs text-muted">{item.bank ?? ''} · {item.received}</p>
				{#if item.excerpt && actions !== 'none'}<p class="mt-1 line-clamp-2 text-sm text-muted">{item.excerpt}</p>{/if}
				{#each item.related as rel (rel.id)}<p class="num mt-1 truncate text-xs text-muted">{rel.merchant ?? rel.excerpt} · {rel.amount && rel.currency ? formatMoney(rel.amount, rel.currency, i18n.lang) : ''} · {rel.received}</p>{/each}
				{#if actions !== 'none'}
					<div class="mt-2 flex flex-wrap gap-2">
						{#if linkable(item)}<button type="button" class="{bigBtn} bg-acc text-white" onclick={() => (linking = item)}><Link class="size-4" aria-hidden="true" />{t('rq.link.open')}</button>{/if}
						{@render fullMail(item)}
						{#if !item.entry}<button type="button" class="{bigBtn} border border-line" onclick={() => openCreate(item)}><Plus class="size-4" aria-hidden="true" />{t('rq.create')}</button>{/if}
						{#if item.outcome === 'unparsed' && !item.template && !item.entry && source?.state !== 'paused' && source?.state !== 'disconnected'}
							<button type="button" class="{bigBtn} text-acct" onclick={() => { actionError = ''; notice = ''; ignoreItem = item.id; }}>{t('rules.private_ignore.action')}</button>
						{/if}
						{#if actions === 'both'}<button type="button" class="{bigBtn} text-muted" disabled={busyMail === item.id} onclick={() => dismiss(item)} aria-busy={busyMail === item.id}><Busy busy={busyMail === item.id} label={t('common.working')}><X class="size-4" aria-hidden="true" />{t('common.discard')}</Busy></button>{/if}
					</div>
					{@render fullPanel(item)}
				{/if}
			</div>
		</div>
	</li>
{/snippet}


<Shell title={t('nav.review')} period>
	<div class="max-w-3xl">
		{#if loading}
			<Loader size="lg" label={t('common.loading')} />
		{:else if error}
			<div class="p-4"><p role="alert" class="text-exp">{error}</p><button type="button" class="mt-3 min-h-11 rounded-lg px-3 text-sm font-semibold text-acct hover:bg-surface2" onclick={() => void load()}>{t('common.retry')}</button></div>
		{:else if !summary.data}
			<Loader size="lg" label={t('common.loading')} />
		{:else}
			<div class="sticky top-0 z-10 bg-bg"><Tabs items={tabs} selected={tab} onselect={(k) => (tab = k)} label={t('rq.aria')} /></div>
			{#if more?.other_periods}
				<p class="mx-2 mt-2 flex min-h-11 items-center justify-between gap-3 px-2 text-sm text-muted" data-testid="review-elsewhere">
					<span>{t(more.other_periods === 1 ? 'review.elsewhere_one' : 'review.elsewhere', { n: String(more.other_periods) })}</span>
					<button type="button" class="{bigBtn} shrink-0 text-acct hover:bg-surface2" aria-label="{t('review.show')}: {t(more.other_periods === 1 ? 'review.elsewhere_one' : 'review.elsewhere', { n: String(more.other_periods) })}" onclick={() => { if (more.other_from && more.other_to) { setRange(more.other_from, more.other_to); tab = 'revisar'; } }}>{t('review.show')}</button>
				</p>
			{/if}
			{#if more?.hidden}
				<p class="mx-2 flex min-h-11 items-center justify-between gap-3 px-2 text-sm text-muted" data-testid="review-hidden">
					<span>{t(more.hidden === 1 ? 'review.hidden_one' : 'review.hidden', { n: String(more.hidden) })}</span>
					<button type="button" class="{bigBtn} shrink-0 text-acct hover:bg-surface2" aria-label="{t('review.show')}: {t(more.hidden === 1 ? 'review.hidden_one' : 'review.hidden', { n: String(more.hidden) })}" onclick={() => { panelRequest.n++; tab = 'revisar'; }}>{t('review.show')}</button>
				</p>
			{/if}
			{#if source && (source.state === 'active' || source.state === 'paused')}
				<div class="mx-2 mt-3 flex items-center gap-3 rounded-xl border border-line/60 bg-surface p-3 text-sm" data-testid="rq-status">
					<span class={source.last_error ? 'text-exp' : 'text-inc'}>{#if source.last_error}<CircleAlert class="size-5" aria-hidden="true" />{:else}<CircleCheck class="size-5" aria-hidden="true" />{/if}</span>
					<div class="min-w-0 flex-1">
						<p class="truncate font-medium">{t(source.state === 'active' ? 'rq.status_active' : 'rq.status_paused', { address: source.address ?? '' })}</p>
						<p class="text-xs text-muted">{source.last_error ? lastErr(source.last_error) : t('rq.status_line', { date: source.last_run_at ?? t('bank.active.never') })}</p>
					</div>
					<a href="/settings?tab=bank-import" class="hidden min-h-11 items-center px-2 text-sm font-semibold text-acct sm:inline-flex">{t('rq.status_link')}</a>
				</div>
			{/if}
			{#if actionError}<p role="alert" class="mx-4 mt-3 text-sm text-exp">{actionError}</p>{/if}
			{#if notice}<p role="status" class="mx-4 mt-3 text-sm font-medium text-inc" data-testid="rq-notice">{notice}</p>{/if}
			<div role="tabpanel" id="panel-{tab}" aria-labelledby="tab-{tab}">
			{#if tab === 'revisar'}
			<h2 class="px-4 pb-1.5 pt-2 text-sm text-muted">{t('review.heading', { n: String(actionable.length) })}</h2>
			{#if !reviewed.length}
				<p class="p-4 text-muted">{t('lists.empty')}</p>
			{:else}
				<ul class="mx-2 divide-y divide-line/60 overflow-hidden rounded-xl border border-line/60 bg-surface">
					{#each reviewed as entry (entry.id)}
						{#if !writable(entry) && entry.id === viewOnlyFirst}<li class="bg-surface2 px-4 py-2"><h3 class="text-xs font-semibold text-muted">{t('entries.view_only')}</h3></li>{/if}
						{@const category = categoryFor(entry)}
						{@const Icon = entry.kind === 'transfer' ? ArrowLeftRight : iconFor(category?.icon)}
						<li class="py-1">
							<button type="button" aria-current={selected?.id === entry.id ? 'true' : undefined} class="flex w-full items-start gap-3 px-4 py-3 text-left hover:bg-surface2 {selected?.id === entry.id ? 'lg:bg-surface2' : ''} focus-visible:ring-2 focus-visible:ring-acc" onclick={() => (selected = entry)}>
								<span class="grid size-10 shrink-0 place-items-center rounded-full text-white" style="background:{entry.kind === 'transfer' ? '#475569' : (category?.color ?? '#64748b')}"><Icon class="size-5" aria-hidden="true" /></span>
								<span class="min-w-0 flex-1"><span class="block truncate text-[15px] font-semibold">{entry.kind === 'transfer' ? t('lists.transfer') : (entry.category?.name ?? t('entries.no_category'))}</span>{#if entry.kind === 'transfer'}<span class="block truncate text-sm text-muted">{transferRoute(entry)}</span>{/if}{#if entry.description}<span class="block truncate text-sm text-muted">{entry.description}</span>{/if}<span class="num block text-xs text-muted">{dateOrTime(entry)} · {accountFor(entry)?.name}</span>{#if bankEntry.get(entry.id)}{@const m = bankEntry.get(entry.id)!}<span class="num mt-0.5 flex items-center gap-1 text-xs text-muted"><Mail class="size-3.5" aria-hidden="true" />{t('rq.source', { bank: m.bank ?? '', digits: m.digits ?? '', date: m.received })}</span>{/if}</span>
								<span class="num shrink-0 font-semibold {entry.kind === 'expense' ? 'text-exp' : entry.kind === 'transfer' ? 'text-ink' : 'text-inc'}"><span class="sr-only">{kindLabel(entry)}: </span>{money(entry)}</span>
							</button>
							<div class="px-4 pb-3 lg:hidden">
								{#if writable(entry)}
									<button type="button" class="mt-3 inline-flex min-h-11 items-center gap-1.5 rounded-lg bg-acc px-3 text-sm font-semibold text-white disabled:opacity-50" disabled={accepting.has(entry.id)} onclick={() => accept(entry)} aria-busy={accepting.has(entry.id)}><Busy busy={accepting.has(entry.id)} label={t('common.working')}><Check class="size-4" aria-hidden="true" />{t('review.accept')}</Busy></button>
									{#if entry.kind === 'transfer'}{:else if changing.has(entry.id)}
										<div class="mt-3"><CategoryGrid categories={categoriesFor(entry)} bind:value={categoryIds[entry.id]} /></div>
										{@render rule(entry)}
									{:else}
										<button type="button" class="mt-3 inline-flex min-h-11 items-center gap-1.5 rounded-lg px-3 text-sm font-semibold text-acct hover:bg-surface2" onclick={() => change(entry)}><Pencil class="size-4" aria-hidden="true" />{t('review.change')}</button>
									{/if}
								{/if}
							</div>
						</li>
					{/each}
				</ul>
			{/if}
			{:else if tab === 'sin'}
				{#each formats as p (p.id)}
					<div class="mx-2 mt-4 rounded-xl border border-amber-500/50 bg-amber-500/10 p-4" data-testid="rq-format">
						<div class="flex items-start gap-3">
							<span class="grid size-10 shrink-0 place-items-center rounded-full bg-surface text-amber-600 dark:text-amber-400"><TriangleAlert class="size-5" aria-hidden="true" /></span>
							<div class="min-w-0 flex-1">
								<h3 class="text-[15px] font-semibold">{t('rq.fmt.title')}</h3>
								<p class="mt-1 text-sm">{t(p.failing === 1 ? 'rq.fmt.body_one' : 'rq.fmt.body', { domain: p.domain, subject: p.subject_regex.replace(/^\(\?i\)\^?/, ''), date: p.created_at.slice(0, 8), n: String(p.failing) })} {p.creator ? t('rq.fmt.by', { who: p.creator }) : ''}</p>
								<div class="mt-3 flex flex-wrap gap-2">
									{#if assistant?.active}
										<a href="/settings?tab=bank-import&add={encodeURIComponent(p.domain)}&replaces={p.id}&back=review" class="{bigBtn} bg-acc text-white"><WandSparkles class="size-4" aria-hidden="true" />{t('rq.fmt.regenerate')}</a>
									{:else}
										<span class="{bigBtn} bg-acc text-white opacity-50" aria-disabled="true"><WandSparkles class="size-4" aria-hidden="true" />{t('rq.fmt.regenerate')}</span>
									{/if}
									<button type="button" class="{bigBtn} border border-line bg-surface" onclick={() => (viewing = viewing === p.id ? null : p.id)}><Eye class="size-4" aria-hidden="true" />{t(viewing === p.id ? 'rq.fmt.see_all' : p.failing === 1 ? 'rq.fmt.see_one' : 'rq.fmt.see_n', { n: String(p.failing) })}</button>
									{#if p.mine}<button type="button" class="{bigBtn} border border-line bg-surface" onclick={() => disableFormat(p)}><Ban class="size-4" aria-hidden="true" />{t('rq.fmt.disable')}</button>{/if}
								</div>
								{#if !assistant?.active}<p class="mt-2 text-sm">{t('rq.fmt.no_key')} <a href="/settings?tab=assistant" class="font-semibold text-acct">{t('rq.fmt.set_up')}</a></p>{/if}
								<p class="mt-2 text-xs text-muted">{t('rq.fmt.note')}</p>
							</div>
						</div>
					</div>
				{/each}
				<h3 class="px-4 pb-1.5 pt-5 text-sm text-muted">{t('rq.sec_unparsed')}</h3>
				{#if !unparsed.length}<p class="p-4 text-muted">{t('lists.empty')}</p>{:else}
					<ul class="mx-2 divide-y divide-line/60 overflow-hidden rounded-xl border border-line/60 bg-surface" data-testid="rq-unparsed">
						{#each unparsed as item (item.id)}{@render mailRow(item, t('rq.unparsed_title', { bank: item.bank ?? '' }), '', Mail, 'both')}{/each}
					</ul>
				{/if}
			{:else if tab === 'cuenta'}
				<h3 class="px-4 pb-1 pt-5 text-sm text-muted">{t('rq.sec_unmapped')}</h3>
				<p class="px-4 pb-2 text-xs text-muted">{t('rq.note_unmapped')}</p>
				{#if fxItems.length}
					<ul class="mx-2 mb-3 divide-y divide-line/60 overflow-hidden rounded-xl border border-line/60 bg-surface" data-testid="rq-fx">
						{#each fxItems as item (item.id)}
							<li class="flex items-start gap-3 px-4 py-3">
								<span class="grid size-10 shrink-0 place-items-center rounded-full bg-surface2 text-muted"><CreditCard class="size-5" aria-hidden="true" /></span>
								<div class="min-w-0 flex-1">
									<p class="text-[15px] font-semibold">{item.merchant}</p>
									{#if directionOf(item)}<p class="text-sm font-semibold" data-testid="direction">{directionOf(item)}</p>{/if}
									<p class="num text-xs text-muted">{item.bank} · {item.occurred}</p>
									<p class="num mt-1 text-2xl font-bold">{amountOf(item)} <span class="text-[13px] font-normal text-muted">· {hintName(item).toLowerCase()}</span></p>
									{#if item.target}
										<p class="mt-2 flex flex-wrap items-baseline justify-between gap-x-2 rounded-lg bg-surface2 px-3 py-2 text-sm"><span class="text-muted">{t('rq.fx.target')}</span><b>{item.target.name}</b></p>
									{:else}
										<label class="mt-2 block text-sm font-semibold">{t('rq.fx.target')}
											<select class="{field} mt-1 w-full" value={fxPick(item)} onchange={(e) => (fxAccount[item.id] = e.currentTarget.value)}>
												<option value="">{t('bank.acc.none')}</option>
												{#if sameCard(item).length}<optgroup label={t('bank.acc.same_card')}>{#each sameCard(item) as a (a.id)}<option value={a.id}>{a.id === hintOf(item)?.suggested_account_id ? `${a.name} · ${t('bank.acc.recommended')}` : `${a.name} · ${a.currency}`}</option>{/each}</optgroup>{/if}
												{#if ownAccounts.filter((a) => !sameCard(item).includes(a)).length}<optgroup label={t('bank.acc.others')}>{#each ownAccounts.filter((a) => !sameCard(item).includes(a)) as a (a.id)}<option value={a.id}>{a.name} · {a.currency}</option>{/each}</optgroup>{/if}
												<option value="new">{t('bank.acc.new')}</option>
											</select>
										</label>
										{#if fxPick(item) === 'new'}<p class="mt-1 text-xs text-muted">{t('bank.acc.new_note', { name: `${item.bank} ····${item.digits} USD` })}</p>{/if}
									{/if}
									<label class="mt-3 block text-sm font-semibold" for="fx-{item.id}">{t('rq.fx.charged', { cur: fxCurrency(item) })}</label>
									<div class="num mt-1 flex min-h-11 items-center rounded-lg border border-line bg-surface px-3 focus-within:border-acc focus-within:ring-1 focus-within:ring-acc">
										<input id="fx-{item.id}" inputmode="decimal" autocomplete="off" placeholder="0,00" class="min-w-0 flex-1 bg-transparent outline-none focus-visible:outline-none" value={fxText(item)} oninput={(e) => (fxAmount[item.id] = e.currentTarget.value)} />
										<span class="text-sm text-muted">{fxCurrency(item)}</span>
									</div>
									<p class="mt-1 text-xs text-muted">{t('rq.fx.from_statement')}</p>
									{#if fxSuggestion(item)}<p class="num mt-1 text-xs text-muted" data-testid="fx-suggestion">{t('rq.fx.suggested', { day: fxSuggestion(item)!.day, amount: formatMoney(fxSuggestion(item)!.amount, fxCurrency(item), i18n.lang) })}</p>{/if}
									{#if fxRate(item)}<p class="num mt-1 text-xs text-muted">{t('rq.fx.rate', { rate: fxRate(item)!, to: fxCurrency(item), from: item.currency ?? '' })}</p>{/if}
									<div class="mt-3 flex flex-wrap gap-2">
										<button type="button" class="{bigBtn} bg-acc text-white" disabled={!fxValid(item) || busyMail === item.id} onclick={() => createFx(item)}>{t('rq.create')}</button>
										<button type="button" class="{bigBtn} text-muted" disabled={busyMail === item.id} onclick={() => dismiss(item)}>{t('rq.ignore')}</button>
									</div>
								</div>
							</li>
						{/each}
					</ul>
				{/if}
				{#if !groups.length && !fxItems.length}<p class="px-4 pb-2 text-muted">{t('lists.empty')}</p>{:else if groups.length}
					<ul class="mx-2 divide-y divide-line/60 overflow-hidden rounded-xl border border-line/60 bg-surface">
						{#each groups as group (group[0].id)}
							{@const first = group[0]}
							<li class="px-4 py-3">
								<div class="flex items-start gap-3">
									<span class="grid size-10 shrink-0 place-items-center rounded-full bg-surface2 text-muted"><CreditCard class="size-5" aria-hidden="true" /></span>
									<div class="min-w-0 flex-1">
										<p class="text-[15px] font-semibold">{hintName(first)}</p>
										<p class="num text-sm text-muted">{first.bank} · {first.currency}</p>
										{#if group.find((i) => i.instrument)}<p class="text-sm font-semibold" data-testid="instrument">{group.find((i) => i.instrument)?.instrument}</p>{/if}
										<p class="num text-xs text-muted">{spanOf(group)}</p>
										<p class="text-xs text-muted">{t('rq.group_network')}</p>
										<p class="mt-1 flex items-center gap-1 text-xs text-muted"><CircleAlert class="size-3.5" aria-hidden="true" />{group.length === 1 ? t('rq.waiting_one') : t('rq.waiting', { n: String(group.length) })}</p>
										<ul class="mt-2 divide-y divide-line/60 rounded-lg bg-surface2 text-sm">
											{#each group as item (item.id)}<li class="px-3 py-2"><div class="flex items-baseline justify-between gap-2"><span class="min-w-0 truncate">{item.merchant}<span class="num block text-xs text-muted">{item.occurred}{directionOf(item) ? ` · ${directionOf(item)}` : ''}</span></span><span class="num shrink-0 font-medium">{amountOf(item)}</span></div>{@render fullMail(item)}{@render fullPanel(item)}</li>{/each}
										</ul>
										<div class="mt-3"><button type="button" class="{bigBtn} bg-acc text-white" onclick={() => openAssign(first)}><Wallet class="size-4" aria-hidden="true" />{t('rq.assign')}</button></div>
									</div>
								</div>
							</li>
						{/each}
					</ul>
				{/if}
				{@render beforeList((i) => i.wait_reason === 'unmapped' || i.wait_reason === 'currency_mismatch')}
			{:else if tab === 'decidir'}
				<h3 class="px-4 pb-1 pt-5 text-sm text-muted">{t('rq.sec_ambiguous')}</h3>
				<p class="px-4 pb-2 text-xs text-muted">{t('rq.note_ambiguous')}</p>
				{#if !queues.ambiguous.length}<p class="px-4 pb-2 text-muted">{t('lists.empty')}</p>{:else}
					<ul class="mx-2 divide-y divide-line/60 overflow-hidden rounded-xl border border-line/60 bg-surface">
						{#each queues.ambiguous as item (item.id)}{@render mailRow(item, `${item.merchant ?? item.bank ?? ''} ${amountOf(item)}`.trim(), flagText(item), CircleAlert, 'both')}{/each}
					</ul>
				{/if}
				{@render beforeList((i) => i.wait_reason !== 'unmapped' && i.wait_reason !== 'currency_mismatch')}
			{:else}
				<div class="flex items-center justify-between px-4 pb-1 pt-5"><h3 class="text-sm text-muted">{t('rq.sec_ignored')}</h3>{#if queues.ignored.length}<button type="button" class="{bigBtn} text-muted" disabled={busyMail === 'all'} onclick={discardAll} aria-busy={busyMail === 'all'}><Busy busy={busyMail === 'all'} label={t('common.working')}><X class="size-4" aria-hidden="true" />{t('rq.discard_all')}</Busy></button>{/if}</div>
				<p class="px-4 pb-2 text-xs text-muted">{t('rq.note_ignored')}</p>
				{#if !queues.ignored.length}<p class="px-4 pb-2 text-muted">{t('lists.empty')}</p>{:else}
					<ul class="mx-2 divide-y divide-line/60 overflow-hidden rounded-xl border border-line/60 bg-surface">
						{#each queues.ignored as item (item.id)}{@render mailRow(item, ignTitle(item), ignReason(item), Mail, 'both')}{/each}
					</ul>
				{/if}
			{/if}
			</div>
		{/if}
	</div>
	{#if linking}{@const item = linking}<LinkDialog {item} onclose={() => (linking = undefined)} onlinked={(c) => linked(item.id, c)} />{/if}
	{#if ignoreItem}<IgnoreRuleDialog id={ignoreItem} onclose={() => (ignoreItem = undefined)} onsaved={ignoreSaved} />{/if}
	{#if toast}
		<div role="status" class="fixed inset-x-4 bottom-4 z-50 flex items-center gap-3 rounded-xl border border-inc/50 bg-surface p-3 shadow-2xl sm:inset-x-auto sm:right-6 sm:bottom-6 sm:max-w-md" data-testid="link-toast">
			<span class="text-inc"><CircleCheck class="size-5" aria-hidden="true" /></span>
			<p class="num min-w-0 flex-1 text-sm font-medium">{toast.text}</p>
			<button type="button" class="{bigBtn} -my-1 -mr-1 text-acct" onclick={undo}>{t('rq.link.undo')}</button>
		</div>
	{/if}
	<dialog bind:this={assignDialog} aria-labelledby="rq-assign-title" class="m-auto w-[min(100%-2rem,28rem)] rounded-xl bg-surface p-0 text-ink shadow-xl backdrop:bg-scrim">
		<form method="dialog" onsubmit={assign} class="flex flex-col gap-4 p-5">
			<h3 id="rq-assign-title" class="text-lg font-semibold">{t('rq.assign_title', { what: target ? `${target.bank} ${hintName(target)} ${target.currency}` : '' })}</h3>
			<label class="flex flex-col gap-1 text-sm font-semibold">{t('rq.assign_pick')}
				<select class={field} bind:value={accountId}>{#each target ? sameCurrency(target) : [] as a (a.id)}<option value={a.id}>{a.name}</option>{/each}</select>
			</label>
			<button type="button" class="{bigBtn} justify-center border border-line" onclick={createAccount}><Plus class="size-4" aria-hidden="true" />{t('rq.assign_create')}</button>
			<p class="text-xs text-muted">{t('rq.assign_note')}</p>
			{#if formError}<p role="alert" class="text-sm text-exp">{formError}</p>{/if}
			<div class="flex flex-col-reverse gap-2 sm:flex-row sm:justify-end">
				<button type="button" class="{bigBtn} border border-line" onclick={() => assignDialog.close()}>{t('common.cancel')}</button>
				<button class="{bigBtn} justify-center bg-acc text-white" disabled={!accountId || !!busyMail} aria-busy={!!busyMail}><Busy busy={!!busyMail} label={t('common.working')}>{t('rq.assign_confirm')}</Busy></button>
			</div>
		</form>
	</dialog>
	<dialog bind:this={createDialog} aria-labelledby="rq-create-title" class="m-auto w-[min(100%-2rem,28rem)] rounded-xl bg-surface p-0 text-ink shadow-xl backdrop:bg-scrim">
		<form method="dialog" onsubmit={create} class="flex flex-col gap-4 p-5">
			<h3 id="rq-create-title" class="text-lg font-semibold">{t('rq.created_title')}</h3>
			<label class="flex flex-col gap-1 text-sm font-semibold">{t('entries.kind')}
				<select class={field} bind:value={form.kind}><option value="expense">{t('review.kind_expense')}</option><option value="income">{t('review.kind_income')}</option></select>
			</label>
			<label class="flex flex-col gap-1 text-sm font-semibold">{t('rq.f_amount')}<input class="{field} num" inputmode="decimal" required bind:value={form.amount} /></label>
			<label class="flex flex-col gap-1 text-sm font-semibold">{t('rq.f_account')}
				<select class={field} bind:value={accountId} required>{#each target ? mailAccounts(target) : [] as a (a.id)}<option value={a.id}>{a.name} · {a.currency}</option>{/each}</select>
			</label>
			<label class="flex flex-col gap-1 text-sm font-semibold">{t('rq.f_description')}<input class={field} bind:value={form.description} /></label>
			<label class="flex flex-col gap-1 text-sm font-semibold">{t('rq.f_category')}
				<select class={field} bind:value={form.categoryId}><option value="">{t('entries.no_category')}</option>{#each formCategories as c (c.id)}<option value={c.id}>{c.name}</option>{/each}</select>
			</label>
			{#if formError}<p role="alert" class="text-sm text-exp">{formError}</p>{/if}
			<div class="flex flex-col-reverse gap-2 sm:flex-row sm:justify-end">
				<button type="button" class="{bigBtn} border border-line" onclick={() => createDialog.close()}>{t('common.cancel')}</button>
				<button class="{bigBtn} justify-center bg-acc text-white" disabled={!accountId || !form.amount}>{t('common.save')}</button>
			</div>
		</form>
	</dialog>
	{#snippet right()}
		{#if tab === 'sin' && panelFormat}
			<div class="space-y-4 p-5" data-testid="rq-panel">
				<p class="text-xs font-semibold uppercase tracking-wide text-muted">{t('rq.fmt.panel_title', { domain: panelFormat.domain })}</p>
				<ol class="space-y-3 text-sm">
					{#each ['rq.fmt.step1', 'rq.fmt.step2', 'rq.fmt.step3', 'rq.fmt.step4'] as const as step, i (step)}
						<li class="flex gap-3"><span class="grid size-6 shrink-0 place-items-center rounded-full border border-line text-xs font-semibold text-muted">{i + 1}</span><span>{t(step)}</span></li>
					{/each}
				</ol>
				{#if assistant?.active}
					<p class="flex items-center gap-1.5 text-xs text-muted"><Sparkles class="size-3.5" aria-hidden="true" />{usesModel ? t('rq.fmt.uses', { who: t(`ai.who.${assistant.active}` as Key), model: usesModel }) : t('rq.fmt.uses_default', { who: t(`ai.who.${assistant.active}` as Key) })}</p>
					<a href="/settings?tab=bank-import&add={encodeURIComponent(panelFormat.domain)}&replaces={panelFormat.id}&back=review" class="{bigBtn} w-full justify-center bg-acc text-white"><WandSparkles class="size-4" aria-hidden="true" />{t('rq.fmt.regenerate')}</a>
				{:else}
					<p class="text-sm">{t('rq.fmt.no_key')} <a href="/settings?tab=assistant" class="font-semibold text-acct">{t('rq.fmt.set_up')}</a></p>
				{/if}
				{#if panelFormat.mine}<button type="button" class="{bigBtn} w-full justify-center border border-line" onclick={() => disableFormat(panelFormat)}><Ban class="size-4" aria-hidden="true" />{t('rq.fmt.disable')}</button>{/if}
			</div>
		{:else if selected}
			<div class="p-6">
				<p class="text-xs font-semibold uppercase tracking-wide text-muted">{t('review.detail', { description: selected.description || t('entries.no_category') })}</p>
				<div class="flex items-center gap-2"><span class="size-3 rounded-full" style="background:{categoryFor(selected)?.color ?? '#64748b'}"></span><span class="font-semibold">{selected.kind === 'transfer' ? `${t('lists.transfer')} · ${transferRoute(selected)}` : (categoryFor(selected)?.name ?? t('entries.no_category'))}</span></div>
				<p class="num mt-4 text-2xl font-semibold {selected.kind === 'expense' ? 'text-exp' : selected.kind === 'transfer' ? 'text-ink' : 'text-inc'}"><span class="sr-only">{kindLabel(selected)}: </span>{money(selected)}</p>
				<p class="mt-2 text-sm text-muted">{dateOrTime(selected)}</p>
				<p class="mt-1 text-sm text-muted">{accountFor(selected)?.name}</p>
				{#if writable(selected)}
					{#if selected.kind !== 'transfer'}
						<div class="mt-6"><CategoryGrid categories={categoriesFor(selected)} bind:value={categoryIds[selected.id]} /></div>
						{@render rule(selected)}
					{/if}
					<div class="mt-4 flex gap-2"><button type="button" class="inline-flex min-h-11 flex-1 items-center justify-center gap-1.5 rounded-lg bg-acc px-3 text-sm font-semibold text-white disabled:opacity-50" disabled={accepting.has(selected.id)} onclick={() => selected && accept(selected)} aria-busy={accepting.has(selected.id)}><Busy busy={accepting.has(selected.id)} label={t('common.working')}><Check class="size-4" aria-hidden="true" />{t('review.accept')}</Busy></button><button type="button" class="inline-flex min-h-11 items-center justify-center rounded-lg border border-line px-3 text-sm font-semibold" onclick={next}>{t('review.next')}</button></div>
				{:else}
					<p class="mt-6 text-sm text-muted">{t('entries.view_only')}</p>
					<button type="button" class="mt-4 inline-flex min-h-11 items-center justify-center rounded-lg border border-line px-3 text-sm font-semibold" onclick={next}>{t('review.next')}</button>
				{/if}
			</div>
		{/if}
	{/snippet}
</Shell>
