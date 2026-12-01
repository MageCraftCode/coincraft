<script lang="ts">
	import { ArrowLeft, Check, CircleAlert, CircleCheck, CircleHelp, CreditCard, ExternalLink, Info, KeyRound, Landmark, Link, Lock, Mail, MailCheck, Pause, Pencil, Play, Plus, RotateCcw, Trash2, TriangleAlert, Unplug, Eye, Funnel, ShieldCheck, Wallet, ChevronRight } from '@lucide/svelte';
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import { client, codeOf, ok, type Schemas } from '#lib/api.ts';
	import BankFlow from './BankFlow.svelte';
	import BankRules from './BankRules.svelte';
	import MerchantRuleDialog from './MerchantRuleDialog.svelte';
	import Loader from '#lib/ui/Loader.svelte';
	import Busy from '#lib/ui/Busy.svelte';
	import { errorText, i18n, t, type Key } from '#lib/i18n.svelte.ts';
	import { formatMoney } from '#lib/money.ts';

	let { me }: { me: Schemas['MeOut'] } = $props();
	type Step = 'intro' | 'mailbox' | 'banks' | 'accounts' | 'dryrun';
	const STEPS: [Step, Key][] = [
		['intro', 'bank.step.permission'],
		['mailbox', 'bank.step.mailbox'],
		['banks', 'bank.step.banks'],
		['accounts', 'bank.step.accounts'],
		['dryrun', 'bank.step.preview']
	];
	// The sixth step ("Activate") is the status view itself.
	const total = 6;
	const GOOGLE_HELP = 'https://myaccount.google.com/apppasswords';
	const SHOWN = 8;

	let src = $state<Schemas['SourceOut'] | null>(null),
		step = $state<Step>('intro'),
		error = $state(''),
		busy = $state(false),
		doing = $state('');
	// Which action owns the busy flag, so only its button shows the coin.
	const on = (w: string) => !!w && busy && doing === w;
	let consent = $state(false),
		address = $state(''),
		password = $state(''),
		tested = $state<Schemas['BankTestOut'] | null>(null);
	let banks = $state<Schemas['BanksOut']>({ available: [], banks: [], unsupported: [] }),
		hints = $state<Schemas['BankHintOut'][]>([]),
		accounts = $state<Schemas['AccountOut'][]>([]),
		categories = $state<Schemas['CategoryOut'][]>([]),
		choice = $state<Record<string, string>>({}),
		dry = $state<Schemas['DryRunOut'] | null>(null),
		showAll = $state(false),
		bookFrom = $state('');
	let rules = $state<Schemas['BankRuleOut'][]>([]),
		// The open merchant rule dialog: { rule: null } = a new rule.
		ruleOpen = $state<{ rule: Schemas['BankRuleOut'] | null } | null>(null),
		newPassword = $state('');
	// The add-a-bank flow: from the unsupported rows of step 3, or "Regenerar" in Review (?add=domain&replaces=id).
	let flow = $state<{ domain: string; label: string; replaces?: string; fromReview: boolean } | null>(null);
	const q = page.url.searchParams;
	if (q.get('add')) flow = { domain: q.get('add')!, label: q.get('add')!, replaces: q.get('replaces') ?? undefined, fromReview: q.get('back') === 'review' };
	async function leaveFlow(saved: boolean) {
		const back = flow?.fromReview;
		flow = null;
		if (back) return void (await goto('/review'));
		await goto('?tab=bank-import', { replace: true, reset: false });
		if (saved && (step === 'banks' || step === 'accounts')) await guard(loadSetup);
	}
	let pwDialog: HTMLDialogElement, discDialog: HTMLDialogElement;

	const key = (h: Schemas['BankHintOut']) => `${h.bank}|${h.hint}|${h.digits}|${h.currency}`;
	const hintName = (h: Schemas['BankHintOut']) => `${h.hint === 'card' ? t('bank.acc.card') : t('bank.acc.account')} ····${h.digits} · ${h.currency}`;
	// An account cannot be in GBP & co: a new account for such a hint is a USD one (its purchases are confirmed in Review).
	const newCurrency = (h: Schemas['BankHintOut']) => (['CRC', 'USD', 'EUR'].includes(h.currency) ? h.currency : 'USD');
	const newName = (h: Schemas['BankHintOut']) => `${h.label} ····${h.digits} ${newCurrency(h)}`;
	// "Misma tarjeta": the accounts the same card is already mapped to in other currencies (and this hint's own).
	const sameCard = (h: Schemas['BankHintOut']) => {
		const ids = new Set(hints.filter((o) => o.bank === h.bank && o.hint === h.hint && o.digits === h.digits).flatMap((o) => (o.account_id ? [o.account_id] : [])));
		if (h.suggested_account_id) ids.add(h.suggested_account_id);
		return accounts.filter((a) => ids.has(a.id));
	};
	const otherAccounts = (h: Schemas['BankHintOut']) => accounts.filter((a) => !sameCard(h).includes(a));
	const chosen = (h: Schemas['BankHintOut']) => accounts.find((a) => a.id === choice[key(h)]);
	const catName = (id?: string | null) => categories.find((c) => c.id === id)?.name ?? t('bank.dry.uncategorised');
	const idx = $derived(STEPS.findIndex(([s]) => s === step));
	const running = $derived(src?.state === 'active' || src?.state === 'paused');

	async function guard<T>(f: () => Promise<T>, what = ''): Promise<T | undefined> {
		error = '';
		doing = what;
		busy = true;
		try {
			return await f();
		} catch (err) {
			error = errorText(codeOf(err));
		} finally {
			busy = false;
		}
	}

	async function load() {
		src = await ok(client.GET('/bank-import/source'));
		address = src.address ?? '';
		if (src.state === 'setup') step = 'mailbox';
		else if (src.state === 'dry_run') {
			step = 'banks';
			await loadSetup();
		} else if (running) await loadStatus();
	}
	async function loadSetup() {
		[banks, hints, accounts] = await Promise.all([ok(client.GET('/bank-import/banks')), ok(client.GET('/bank-import/hints')), ok(client.GET('/accounts'))]);
		accounts = accounts.filter((a) => !a.archived && a.access === 'owner');
		choice = Object.fromEntries(hints.map((h) => [key(h), h.account_id ?? h.suggested_account_id ?? '']));
	}
	async function loadStatus() {
		[rules, categories] = await Promise.all([ok(client.GET('/bank-import/rules')), ok(client.GET('/categories'))]);
	}
	$effect(() => {
		void guard(load);
	});

	async function test() {
		tested = null;
		await guard(async () => {
			tested = await ok(client.POST('/bank-import/source/test', { body: { address: address || null, password: password || null } }));
		}, 'test');
	}
	const canContinue = $derived((tested?.ok ?? false) || (!!src?.app_password.set && !password && address === (src?.address ?? '')));

	// Saves the source, then a first read (no entries are written) so the banks and cards found can be listed.
	async function toBanks() {
		await guard(async () => {
			src = await ok(client.PUT('/bank-import/source', { body: { address, password: password || null } }));
			password = '';
			dry = await ok(client.POST('/bank-import/dry-run'));
			await loadSetup();
			step = 'banks';
		}, 'continue');
	}

	async function toDryRun() {
		await guard(async () => {
			for (const h of hints) {
				const want = choice[key(h)] ?? '';
				if ((h.account_id ?? '') === want) continue;
				let id = want;
				if (want === 'new') {
					const a = await ok(client.POST('/accounts', { body: { name: newName(h), type: h.hint === 'card' ? 'card' : 'bank', currency: newCurrency(h), initial_balance: '0' } }));
					id = a.id;
					// Remembered at once: a retry after a later failure must not create the account again.
					choice[key(h)] = id;
				}
				await ok(client.PUT('/bank-import/account-map', { body: { bank: h.bank, hint: h.hint, digits: h.digits, currency: h.currency, account_id: id || null } }));
				h.account_id = id || null;
			}
			dry = await ok(client.POST('/bank-import/dry-run'));
			[hints, accounts, categories] = await Promise.all([ok(client.GET('/bank-import/hints')), ok(client.GET('/accounts')), ok(client.GET('/categories'))]);
			showAll = false;
			step = 'dryrun';
		}, 'preview');
	}

	async function activate() {
		await guard(async () => {
			await ok(client.PUT('/bank-import/source', { body: { address: src?.address ?? '', book_from: bookFrom || src?.today } }));
			src = await ok(client.POST('/bank-import/activate'));
			// Book what is already read now instead of waiting for the next 5-minute pass.
			await client.POST('/bank-import/run').catch(() => undefined);
			src = await ok(client.GET('/bank-import/source'));
			await loadStatus();
		}, 'activate');
	}
	const act = (path: '/bank-import/pause' | '/bank-import/resume') =>
		guard(async () => {
			src = await ok(client.POST(path));
		}, path);

	async function savePassword(e: SubmitEvent) {
		e.preventDefault();
		await guard(async () => {
			src = await ok(client.PUT('/bank-import/source', { body: { address: src!.address!, password: newPassword } }));
			newPassword = '';
			pwDialog.close();
			if (src.state === 'paused') src = await ok(client.POST('/bank-import/resume'));
		}, 'pw');
	}
	// Own flag: the confirm button must not look disabled while an unrelated request is running.
	let disconnecting = $state(false);
	async function disconnect() {
		disconnecting = true;
		await guard(async () => {
			src = await ok(client.DELETE('/bank-import/source'));
			discDialog.close();
			consent = false;
			tested = null;
			step = 'intro';
		});
		disconnecting = false;
	}
	const delRule = (r: Schemas['BankRuleOut']) =>
		guard(async () => {
			await ok(client.DELETE('/bank-import/rules/{id}', { params: { path: { id: r.id } } }));
			rules = rules.filter((x) => x.id !== r.id);
		});

	const card = 'rounded-xl border border-line/60 bg-surface p-4 lg:p-6';
	const btn = 'inline-flex min-h-11 items-center justify-center gap-2 rounded-lg px-4 text-sm font-semibold disabled:opacity-50';
	const primary = `${btn} bg-acc text-white`;
	const outline = `${btn} border border-line`;
	const field = 'min-h-11 w-full rounded-lg border border-line bg-surface2 px-3 text-[15px]';
	const lastErr = (c?: string | null) => (c === 'auth_failed' || c === 'no_password' || c === 'mail_fetch' ? t(`bank.lasterr.${c}`) : '');
</script>

{#snippet head(title: string, sub?: string)}
	<h2 class="text-xl font-semibold">{title}</h2>
	{#if sub}<p class="mt-1 text-sm text-muted">{sub}</p>{/if}
{/snippet}
{#snippet foot(next: () => void, label: string, enabled: boolean, Icon: typeof ChevronRight = ChevronRight, what = '')}
	<div class="mt-6 flex flex-col-reverse gap-2 sm:flex-row sm:justify-between">
		{#if idx > 0}
			<button type="button" class={outline} onclick={() => (step = STEPS[idx - 1][0])}><ArrowLeft class="size-4" aria-hidden="true" />{t('bank.back')}</button>
		{:else}<span></span>{/if}
		<button type="button" class={primary} disabled={!enabled || busy} aria-busy={on(what)} onclick={next}><Busy busy={on(what)} label={t('common.working')}>{label}<Icon class="size-4" aria-hidden="true" /></Busy></button>
	</div>
{/snippet}
{#snippet count(n: number, label: string, tone = '')}
	<div class="min-w-0 rounded-xl bg-surface2 p-3 text-center"><p class="num text-2xl font-semibold {tone}">{n}</p><p class="mt-0.5 text-xs text-muted">{label}</p></div>
{/snippet}

{#if error}<p role="alert" class="mb-3 text-exp">{error}</p>{/if}

{#if flow}
	<BankFlow domain={flow.domain} label={flow.label} replaces={flow.replaces} isAdmin={me.is_admin} onexit={leaveFlow} />
{:else if !src}
	<Loader size="lg" label={t('common.loading')} />
{:else if running}
	<div class={card}>
		<div class="flex items-start gap-3">
			<span class="grid size-10 shrink-0 place-items-center rounded-full {src.state === 'active' ? 'bg-incf/15 text-inc' : 'bg-surface2 text-muted'}">
				{#if src.state === 'active'}<CircleCheck class="size-6" aria-hidden="true" />{:else}<Pause class="size-6" aria-hidden="true" />{/if}
			</span>
			<div class="min-w-0 flex-1">
				<h2 class="text-xl font-semibold" data-testid="bank-state">{src.state === 'active' ? t('bank.active.title') : t('bank.paused.title')}</h2>
				<p class="break-words text-sm text-muted">{t('bank.active.line', { address: src.address ?? '', date: src.last_ok_at ?? src.last_run_at ?? t('bank.active.never') })}</p>
				{#if src.book_from}<p class="text-sm text-muted" data-testid="bank-book-from">{t('bank.active.book_from', { date: src.book_from.replace(/^\d\d(\d\d)-(\d\d)-(\d\d)$/, '$3/$2/$1') })}</p>{/if}
				{#if lastErr(src.last_error)}<p role="status" class="mt-1 text-sm text-exp">{lastErr(src.last_error)}</p>{/if}
			</div>
		</div>
		<div class="mt-5 grid grid-cols-2 gap-2 sm:grid-cols-4">
			{@render count(src.counts.imported, t('bank.count.imported'))}
			{@render count(src.counts.pending, t('bank.count.pending'))}
			{@render count(src.counts.ignored, t('bank.count.ignored'))}
			{@render count(src.counts.unparsed, t('bank.count.unparsed'))}
		</div>
		<div class="mt-5 flex flex-col gap-2 sm:flex-row sm:flex-wrap">
			{#if src.state === 'active'}
				<button class={outline} disabled={busy} aria-busy={on('/bank-import/pause')} onclick={() => act('/bank-import/pause')}><Busy busy={on('/bank-import/pause')} label={t('common.working')}><Pause class="size-4" aria-hidden="true" />{t('bank.pause')}</Busy></button>
			{:else}
				<button class={outline} disabled={busy} aria-busy={on('/bank-import/resume')} onclick={() => act('/bank-import/resume')}><Busy busy={on('/bank-import/resume')} label={t('common.working')}><Play class="size-4" aria-hidden="true" />{t('bank.resume')}</Busy></button>
			{/if}
			<button class={outline} onclick={() => pwDialog.showModal()}><KeyRound class="size-4" aria-hidden="true" />{t('bank.change_pw')}</button>
			<button class="{outline} text-exp sm:ml-auto" onclick={() => discDialog.showModal()}><Unplug class="size-4" aria-hidden="true" />{t('bank.disconnect')}</button>
		</div>
	</div>
	<div class="{card} mt-4">
		<div class="flex flex-col gap-3 sm:flex-row sm:items-start sm:justify-between">
			<div>
				<h2 class="text-lg font-semibold">{t('bank.rules.title')}</h2>
				<p class="mt-1 text-sm text-muted">{t('bank.rules.lead')}</p>
			</div>
			<button class="{primary} sm:shrink-0" onclick={() => (ruleOpen = { rule: null })}><Plus class="size-4" aria-hidden="true" />{t('bank.rules.new')}</button>
		</div>
		{#if !rules.length}<p class="mt-3 text-sm">{t('bank.rules.empty')}</p>{/if}
		<ul class="mt-3 divide-y divide-line/60">
			{#each rules as r (r.id)}
				<li class="flex min-h-14 items-center gap-3 py-2">
					<div class="min-w-0 flex-1">
						<p class="truncate text-[15px] font-medium {r.pattern ? 'font-mono' : 'uppercase'}">{r.merchant}</p>
						<div class="mt-0.5 flex flex-wrap items-center gap-x-2 gap-y-1">
							<p class="flex items-center gap-1 text-xs text-muted"><ChevronRight class="size-3.5" aria-hidden="true" />{catName(r.category_id)}</p>
							{#if r.pattern}<span class="inline-flex items-center gap-1 whitespace-nowrap rounded-full bg-acc/15 px-2 py-0.5 text-xs font-semibold text-acct"><Funnel class="size-3.5" aria-hidden="true" />{t('bank.pat.badge')}</span>{/if}
							{#if r.charges.length}<span class="inline-flex items-center gap-1 whitespace-nowrap rounded-full bg-budf/15 px-2 py-0.5 text-xs font-semibold text-bud"><Link class="size-3.5" aria-hidden="true" />{r.charges.length === 1 ? t('bank.rules.charges_one') : t('bank.rules.charges', { n: String(r.charges.length) })}</span>{/if}
						</div>
					</div>
					<button class="grid size-11 place-items-center rounded-lg text-muted" aria-label={t('bank.rules.edit', { merchant: r.merchant })} onclick={() => (ruleOpen = { rule: r })}><Pencil class="size-4" aria-hidden="true" /></button>
					<button class="grid size-11 place-items-center rounded-lg text-muted" aria-label={t('bank.rules.delete', { merchant: r.merchant })} onclick={() => delRule(r)}><Trash2 class="size-4" aria-hidden="true" /></button>
				</li>
			{/each}
		</ul>
	</div>
	<BankRules {categories} />
{:else}
	<!-- Stepper: segmented bar + "Paso N de 6" on a phone, labelled steps from sm up. -->
	<div class="mb-5">
		<p class="mb-2 text-sm sm:hidden"><span class="font-semibold">{t('bank.step_of', { n: String(idx + 1) })}</span> <span class="text-muted">· {t(STEPS[idx][1])}</span></p>
		<ol class="flex gap-1.5 sm:gap-0" aria-label={t('bank.progress')}>
			{#each STEPS as [s, label], i (s)}
				<li aria-current={i === idx ? 'step' : undefined} class="min-w-0 flex-auto">
					<div class="h-1.5 rounded-full sm:hidden {i <= idx ? 'bg-acc' : 'bg-line'}"></div>
					<div class="hidden items-center gap-2 pr-1 sm:flex">
						<span class="grid size-7 shrink-0 place-items-center rounded-full text-xs font-semibold {i < idx ? 'bg-acc text-white' : i === idx ? 'text-acct ring-2 ring-acc' : 'border border-line text-muted'}">
							{#if i < idx}<Check class="size-4" aria-hidden="true" />{:else}{i + 1}{/if}
						</span>
						<span class="text-sm leading-tight {i === idx ? 'font-semibold' : 'text-muted'}">{t(label)}</span>
						<span class="h-px min-w-2 flex-1 {i < idx ? 'bg-acc' : 'bg-line'}"></span>
					</div>
				</li>
			{/each}
			<li class="min-w-0 flex-none sm:flex-auto max-sm:flex-1"><div class="h-1.5 rounded-full bg-line sm:hidden"></div><div class="hidden items-center gap-2 sm:flex"><span class="grid size-7 shrink-0 place-items-center rounded-full border border-line text-xs font-semibold text-muted">{total}</span><span class="text-sm leading-tight text-muted">{t('bank.step.activate')}</span></div></li>
		</ol>
	</div>

	{#if step === 'intro'}
		{#snippet item(Icon: typeof Eye, title: string, body: string)}
			<li class="flex gap-3"><span class="grid size-9 shrink-0 place-items-center rounded-lg bg-surface2 text-acct"><Icon class="size-5" aria-hidden="true" /></span><div class="min-w-0"><p class="text-[15px] font-semibold">{title}</p><p class="text-sm text-muted">{body}</p></div></li>
		{/snippet}
		<div class={card}>
			{@render head(t('bank.intro.title'), t('bank.intro.lead'))}
			<ul class="mt-5 space-y-4">
				{@render item(MailCheck, t('bank.intro.read_t'), t('bank.intro.read_d'))}
				{@render item(Eye, t('bank.intro.ro_t'), t('bank.intro.ro_d'))}
				{@render item(Unplug, t('bank.intro.you_t'), t('bank.intro.you_d'))}
			</ul>
			<div class="mt-5 rounded-xl border border-amber-500/50 bg-amber-500/10 p-4">
				<p class="flex items-start gap-2 text-[15px] font-semibold"><TriangleAlert class="size-5 shrink-0 text-amber-600 dark:text-amber-400" aria-hidden="true" />{t('bank.warn.title')}</p>
				<p class="mt-2 text-sm">{t('bank.warn.body')}</p>
				<p class="mt-2 flex gap-2 rounded-lg bg-surface p-3 text-sm"><ShieldCheck class="size-5 shrink-0 text-inc" aria-hidden="true" />{t('bank.warn.safer')}</p>
			</div>
			<label class="mt-5 flex min-h-11 items-start gap-3"><input type="checkbox" class="mt-0.5 size-5 accent-[var(--acc)]" bind:checked={consent} /><span class="text-sm">{t('bank.consent')}</span></label>
			{@render foot(() => (step = 'mailbox'), t('bank.continue'), consent)}
		</div>
	{:else if step === 'mailbox'}
		<div class={card}>
			{@render head(t('bank.mb.title'), t('bank.mb.lead'))}
			<div class="mt-5 space-y-4">
				<div>
					<label for="bank-addr" class="mb-1.5 block text-sm font-semibold">{t('bank.mb.address')}</label>
					<input id="bank-addr" type="email" autocomplete="off" class={field} bind:value={address} oninput={() => (tested = null)} />
				</div>
				<div>
					<label for="bank-pw" class="mb-1.5 block text-sm font-semibold">{t('bank.mb.password')}</label>
					<div class="relative">
						<Lock class="absolute left-3 top-1/2 size-4 -translate-y-1/2 text-muted" aria-hidden="true" />
						<!-- new-password on purpose: with "off" Chrome still autofills the saved login password here. -->
						<input id="bank-pw" type="password" autocomplete="new-password" placeholder="xxxx xxxx xxxx xxxx" class="{field} num pl-9" bind:value={password} oninput={() => (tested = null)} />
					</div>
					<p class="mt-1.5 text-xs text-muted">
						{#if src.app_password.set}<span data-testid="bank-pw-saved" class="font-semibold text-inc">{t('bank.mb.saved', { date: src.app_password.updated_at ?? '' })}</span> · {t('bank.mb.keep')}{:else}{t('bank.mb.password_hint')}{/if}
					</p>
					<a href={GOOGLE_HELP} target="_blank" rel="noopener noreferrer" class="inline-flex min-h-11 items-center gap-1.5 text-sm font-semibold text-acct"><CircleHelp class="size-4" aria-hidden="true" />{t('bank.mb.help')}<ExternalLink class="size-3.5" aria-hidden="true" /></a>
				</div>
			</div>
			<div class="mt-2 flex flex-col gap-3 sm:flex-row sm:items-center">
				<button type="button" class={outline} disabled={busy || !address || (!password && !src.app_password.set)} aria-busy={on('test')} onclick={test}><Busy busy={on('test')} label={t('common.testing')}><RotateCcw class="size-4" aria-hidden="true" />{t('bank.mb.test')}</Busy></button>
				{#if on('test')}
					<Loader size="md" label={t('common.testing')} sub={t('common.minute')} />
				{:else if tested?.ok}
					<p role="status" class="flex items-center gap-2 text-sm font-semibold text-inc"><CircleCheck class="size-5 shrink-0" aria-hidden="true" />{tested.found === 1 ? t('bank.mb.found_one') : t('bank.mb.found', { n: String(tested.found ?? 0) })}</p>
				{:else if tested}
					<p role="alert" class="flex items-center gap-2 text-sm font-semibold text-exp"><CircleAlert class="size-5 shrink-0" aria-hidden="true" />{t(tested.code === 'auth_failed' ? 'bank.test.auth_failed' : 'bank.test.connect_failed')}</p>
				{:else}<p class="text-sm text-muted">{t('bank.mb.test_hint')}</p>{/if}
			</div>
			{#if on('continue')}<div class="mt-4"><Loader label={t('bank.reading')} sub={t('common.minute')} /></div>{/if}
			{@render foot(toBanks, t('bank.continue'), canContinue, ChevronRight, 'continue')}
		</div>
	{:else if step === 'banks'}
		<div class={card}>
			{@render head(t('bank.banks.title'), t('bank.banks.lead'))}
			<h3 class="mb-1.5 mt-5 text-sm text-muted">{t('bank.banks.supported')}</h3>
			{#if banks.banks.length}
				<ul class="divide-y divide-line/60 overflow-hidden rounded-xl border border-line/60">
					{#each banks.banks as b (b.bank)}
						<li class="flex min-h-16 items-center gap-3 px-4 py-2">
							<span class="grid size-10 shrink-0 place-items-center rounded-lg bg-surface2 text-muted"><Landmark class="size-5" aria-hidden="true" /></span>
							<p class="min-w-0 flex-1 text-[15px] font-semibold">{b.label}</p>
							<span class="num shrink-0 text-right text-sm"><b class="block text-base">{b.count}</b><span class="text-xs text-muted">{t('bank.banks.emails_label')}</span></span>
						</li>
					{/each}
				</ul>
			{:else}<p class="text-sm">{t('bank.banks.none')}</p>{/if}
			{#if banks.unsupported.length}
				<h3 class="mb-1.5 mt-5 text-sm text-muted">{t('bank.banks.others')}</h3>
				<ul class="divide-y divide-line/60 overflow-hidden rounded-xl border border-line/60">
					{#each banks.unsupported as u (u.domain)}
						<li class="px-4 py-2">
							<div class="flex min-h-12 items-center gap-3">
								<span class="grid size-10 shrink-0 place-items-center rounded-lg bg-surface2 text-muted"><CircleHelp class="size-5" aria-hidden="true" /></span>
								<div class="min-w-0 flex-1"><p class="break-all text-[15px]">{u.label} · {u.domain}</p><p class="num text-xs text-muted">{t('bank.banks.emails', { n: String(u.count) })}</p></div>
								<span class="shrink-0 rounded-full border border-line bg-surface2 px-2 py-0.5 text-xs font-medium text-muted">{t('bank.banks.not_supported')}</span>
							</div>
							<div class="ml-[52px]">
								<button type="button" class="inline-flex min-h-11 items-center text-xs font-semibold text-acct underline underline-offset-2" onclick={() => (flow = { domain: u.domain, label: u.label, fromReview: false })}>{t('bank.banks.add_support')}</button>
							</div>
						</li>
					{/each}
				</ul>
			{/if}
			<p class="mt-3 flex items-start gap-2 text-sm text-muted"><Info class="mt-0.5 size-4 shrink-0" aria-hidden="true" />{t('bank.banks.note')}</p>
			{@render foot(() => (step = 'accounts'), t('bank.continue'), true)}
		</div>
	{:else if step === 'accounts'}
		<div class={card}>
			{@render head(t('bank.acc.title'), t('bank.acc.lead'))}
			{#if !hints.length}<p class="mt-5 text-sm">{t('bank.acc.empty')}</p>{/if}
			<ul class="mt-5 divide-y divide-line/60 overflow-hidden rounded-xl border border-line/60">
				{#each hints as h (key(h))}
					<li class="flex flex-col gap-3 p-4 md:flex-row md:items-center">
						<div class="min-w-0 md:flex-1">
							<p class="text-[15px] font-semibold">{h.label}</p>
							<p class="num flex flex-wrap items-center gap-x-2 text-sm text-muted">
								{#if h.hint === 'card'}<CreditCard class="inline size-4" aria-hidden="true" />{:else}<Landmark class="inline size-4" aria-hidden="true" />{/if}{hintName(h)}
							</p>
						</div>
						<div class="shrink-0 md:w-72">
							<select class="{field} {choice[key(h)] === 'new' ? '!border-acc ring-1 ring-acc' : ''}" aria-label={t('bank.acc.pick', { what: `${h.label} ${hintName(h)}` })} bind:value={choice[key(h)]}>
								<option value="">{t('bank.acc.none')}</option>
								{#if sameCard(h).length}
									<optgroup label={t('bank.acc.same_card')}>{#each sameCard(h) as a (a.id)}<option value={a.id}>{a.id === h.suggested_account_id ? `${a.name} · ${t('bank.acc.recommended')}` : `${a.name} · ${a.currency}`}</option>{/each}</optgroup>
								{/if}
								{#if otherAccounts(h).length}
									<optgroup label={t('bank.acc.others')}>{#each otherAccounts(h) as a (a.id)}<option value={a.id}>{a.name} · {a.currency}</option>{/each}</optgroup>
								{/if}
								<option value="new">{t('bank.acc.new')}</option>
							</select>
							{#if chosen(h) && chosen(h)?.currency !== h.currency}<p class="mt-1 flex items-start gap-1.5 text-xs text-muted" data-testid="bank-acc-fx-help"><Info class="mt-0.5 size-3.5 shrink-0" aria-hidden="true" />{t('bank.acc.fx_help', { from: h.currency, to: chosen(h)?.currency ?? '' })}</p>{/if}
							{#if choice[key(h)] === 'new'}<p class="mt-1 text-xs text-muted">{t('bank.acc.new_note', { name: newName(h) })}</p>{/if}
						</div>
					</li>
				{/each}
			</ul>
			<p class="mt-3 flex items-start gap-2 text-sm text-muted"><Wallet class="mt-0.5 size-4 shrink-0" aria-hidden="true" />{t('bank.acc.note')}</p>
			{#if on('preview')}<div class="mt-4"><Loader label={t('bank.previewing')} sub={t('common.minute')} /></div>{/if}
			{@render foot(toDryRun, t('bank.acc.preview'), true, ChevronRight, 'preview')}
		</div>
	{:else if step === 'dryrun' && dry}
		<div class={card}>
			{@render head(t('bank.dry.title'), t('bank.dry.lead'))}
			<div class="mt-5 grid grid-cols-2 gap-2 sm:grid-cols-4" data-testid="bank-dry-counts">
				{@render count(dry.would_create, t('bank.dry.would'), 'text-inc')}
				{@render count(dry.counts.ignored, t('bank.dry.ignored'))}
				{@render count(dry.counts.unparsed, t('bank.dry.unparsed'))}
				<!-- From the items, not the stored counts: those only change on a real run. -->
				{@render count(dry.items.filter((i) => i.status === 'unmapped' || i.status === 'currency_mismatch').length, t('bank.dry.unmapped'))}
			</div>
			{#if !dry.items.length}<p class="mt-4 text-sm">{t('bank.dry.empty')}</p>{/if}
			<ul class="mt-4 divide-y divide-line/60 overflow-hidden rounded-xl border border-line/60" aria-label={t('bank.dry.title')}>
				{#each showAll ? dry.items : dry.items.slice(0, SHOWN) as it, i (i)}
					<li class="flex items-start gap-3 px-4 py-3">
						<div class="min-w-0 flex-1">
							<div class="flex justify-between gap-2">
								<p class="truncate text-[15px] font-semibold">{catName(it.category_id)}</p>
								<span class="num shrink-0 font-semibold {it.kind === 'income' ? 'text-inc' : it.kind === 'expense' ? 'text-exp' : ''}">{formatMoney(it.amount, it.currency, i18n.lang)}</span>
							</div>
							<p class="truncate text-sm text-muted">{it.merchant}</p>
							<p class="mt-1 flex flex-wrap items-center gap-x-2 gap-y-1 text-xs text-muted">
								<span class="inline-flex items-center gap-1"><Mail class="size-3.5 shrink-0" aria-hidden="true" />{it.bank ?? ''}{it.digits ? ` ····${it.digits}` : ''} · {it.occurred}</span>
								<span class="rounded-full px-2 py-0.5 text-xs font-medium {it.status === 'would_create' ? 'bg-budf/15 text-bud' : 'border border-line bg-surface2 text-muted'}">{it.status === 'would_create' ? t('bank.dry.would_badge') : t('bank.dry.waits_badge')}</span>
							</p>
						</div>
					</li>
				{/each}
			</ul>
			{#if !showAll && dry.items.length > SHOWN}<button type="button" class="min-h-11 w-full py-3 text-center text-sm font-semibold text-acct" onclick={() => (showAll = true)}>{t('bank.dry.show_all', { n: String(dry.items.length) })}</button>{/if}
			<label class="mt-4 flex flex-col gap-1 text-sm font-semibold">{t('bank.dry.book_from')}<input type="date" class="{field} num" value={bookFrom || src?.today} oninput={(e) => (bookFrom = e.currentTarget.value)} required /></label>
			<p class="mt-1 text-xs text-muted">{t('bank.dry.book_from_hint')}</p>
			<p class="mt-4 flex gap-2 rounded-xl bg-surface2 p-3 text-sm"><Info class="mt-0.5 size-4 shrink-0" aria-hidden="true" /><span>{t('bank.dry.info')}</span></p>
			{@render foot(activate, t('bank.dry.activate'), true, Check, 'activate')}
		</div>
	{/if}
{/if}

<dialog bind:this={pwDialog} aria-labelledby="bank-pw-title" onclose={() => (newPassword = '')} class="m-auto w-[min(100%-2rem,28rem)] rounded-xl bg-surface p-0 text-ink shadow-xl backdrop:bg-scrim">
	<form method="dialog" onsubmit={savePassword} class="flex flex-col gap-4 p-5">
		<h3 id="bank-pw-title" class="text-lg font-semibold">{t('bank.pw.title')}</h3>
		<label class="flex flex-col gap-1 text-sm font-semibold">{t('bank.mb.password')}<input type="password" autocomplete="new-password" class="{field} num" bind:value={newPassword} /></label>
		<div class="flex flex-col-reverse gap-2 sm:flex-row sm:justify-end">
			<button type="button" class={outline} onclick={() => pwDialog.close()}>{t('common.cancel')}</button>
			<button class={primary} disabled={!newPassword || busy} aria-busy={on('pw')}><Busy busy={on('pw')} label={t('common.saving')}>{t('common.save')}</Busy></button>
		</div>
	</form>
</dialog>

<dialog bind:this={discDialog} aria-labelledby="bank-disc-title" class="m-auto w-[min(100%-2rem,24rem)] rounded-xl bg-surface p-0 text-ink shadow-xl backdrop:bg-scrim">
	<div class="p-5">
		<h3 id="bank-disc-title" class="text-lg font-semibold">{t('bank.disc.title')}</h3>
		<p class="mt-2 text-sm text-muted">{t('bank.disc.body')}</p>
		<div class="mt-5 flex flex-col-reverse gap-2 sm:flex-row sm:justify-end">
			<button type="button" class={outline} onclick={() => discDialog.close()}>{t('common.cancel')}</button>
			<button type="button" class="{btn} bg-expf text-white" disabled={disconnecting} aria-busy={disconnecting} onclick={disconnect}><Busy busy={disconnecting} label={t('common.working')}><Unplug class="size-4" aria-hidden="true" />{t('bank.disc.confirm')}</Busy></button>
		</div>
	</div>
</dialog>

{#if ruleOpen}
	<MerchantRuleDialog rule={ruleOpen.rule} {rules} {categories} onsaved={async () => void (rules = await ok(client.GET('/bank-import/rules')))} onclose={() => (ruleOpen = null)} />
{/if}
