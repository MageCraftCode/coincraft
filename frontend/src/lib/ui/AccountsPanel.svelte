<script lang="ts">
	import Loader from './Loader.svelte';
	import { onMount } from 'svelte';
	import { ArrowLeftRight, GripVertical, ChevronLeft, ChevronRight, CreditCard, Landmark, PiggyBank, Pencil, Users, Wallet, X } from '@lucide/svelte';
	import { client, codeOf, ok, type Schemas } from '#lib/api.ts';
	import { errorText, i18n, t } from '#lib/i18n.svelte.ts';
	import { me } from '#lib/me.svelte.ts';
	import { connectivity } from '#lib/connectivity.svelte.ts';
	import { formatMoney } from '#lib/money.ts';
	import { bounds, labelOf, neighbourMonth, period, pruneExcluded, rangeError, rangeLabel, rangeNumeric, setExcluded, setMonth, setRange, shiftMonth, toggleAccount, togglePlanned } from '#lib/period.svelte.ts';
	import { currentOfflineSnapshot } from '#lib/offline/repository.ts';
	import { offlineState } from '#lib/offline/state.svelte.ts';
	import { offlineTimestamp } from '#lib/offline/time.ts';
	import { loadSummary, summary } from '#lib/summary.svelte.ts';
	import { orderSaver } from '#lib/orderSaver.ts';
	import SortableList from './SortableList.svelte';
	import TransferForm from './TransferForm.svelte';

	let { onclose, onwrite }: { onclose: () => void; onwrite?: () => void } = $props();

	let accounts = $state<Schemas['AccountOut'][]>([]),
		transfer = $state(false),
		closeBtn = $state<HTMLButtonElement>();
	// Range inputs show the end inclusive; the API's `to` is exclusive.
	const iso = (d: Date) => d.toISOString().slice(0, 10);
	const addDays = (s: string, n: number) => iso(new Date(Date.parse(`${s}T00:00:00Z`) + n * 864e5));
	let loaded = $state(false),
		loadError = $state(''),
		from = $state(''),
		until = $state('');
	const live = $derived(accounts.filter((a) => !a.archived));
	const offlineMode = $derived(typeof navigator !== 'undefined' && (!navigator.onLine || connectivity.status === 'offline' || connectivity.status === 'serverUnavailable'));
	const allOn = $derived(period.excluded.length === 0);
	const icon = (a: Schemas['AccountOut']) => (a.shared ? Users : ({ cash: Wallet, bank: Landmark, card: CreditCard, savings: PiggyBank } as Record<string, typeof Wallet>)[a.type] ?? Landmark);

	let orderError = $state('');
	// Optimistic: show the new order now; the saver reloads the server's list if a save fails. Archived accounts follow the live ones.
	const save = orderSaver((ids) => client.PUT('/accounts/order', { body: { ids } }), (isCurrent) => refresh(isCurrent), (code) => (orderError = errorText(code)));
	function reorder(next: Schemas['AccountOut'][]) {
		accounts = [...next, ...accounts.filter((a) => a.archived)];
		orderError = '';
		save(accounts.map((a) => a.id));
	}
	async function refresh(isCurrent = () => true) {
		try {
			const fresh = await ok(client.GET('/accounts'));
			if (!isCurrent()) return;
			accounts = fresh;
			pruneExcluded(accounts.filter((a) => !a.archived).map((a) => a.id));
			loadError = '';
		} catch (error) {
			if (offlineMode && offlineState.cachedProfile?.userId === me.id) {
				const snapshot = await currentOfflineSnapshot(offlineState.cachedProfile);
				if (snapshot) {
					if (!isCurrent()) return;
					accounts = snapshot.accounts;
					loadError = '';
					return;
				}
			}
			if (isCurrent()) loadError = offlineMode ? t('offline.unavailable') : errorText(codeOf(error));
		}
	}
	onMount(() => {
		void refresh().finally(() => (loaded = true));
		if (!period.month) {
			from = period.from!;
			until = addDays(period.to!, -1);
		}
		closeBtn?.focus();
	});

	function showRange() {
		if (!period.month) return;
		rangeProblem = null;
		const b = bounds();
		from = b.from;
		until = addDays(b.to, -1);
		setRange(b.from, b.to);
	}
	function showMonth() {
		setMonth(period.month ?? labelOf(bounds().from));
	}
	let rangeProblem = $state<'order' | 'long' | null>(null);
	function editRange() {
		if (!from || !until) return;
		rangeProblem = rangeError(from, until);
		if (!rangeProblem) setRange(from, addDays(until, 1));
	}
	async function saved() {
		await Promise.all([refresh(), loadSummary()]);
		onwrite?.();
	}
	const seg = (on: boolean) => `flex-1 rounded-md py-1.5 text-center ${on ? 'bg-surface font-semibold shadow-sm' : 'text-muted'}`;
	const date = 'min-h-11 w-full rounded border border-line bg-surface px-2';
</script>

<svelte:window onkeydown={(e) => e.key === 'Escape' && !transfer && onclose()} />

<div id="accounts-panel" role="dialog" aria-label={t('panel.title')} class="fixed inset-0 z-30 flex justify-end lg:absolute lg:inset-auto lg:inset-y-0 lg:right-0 lg:w-[420px]">
	<button type="button" tabindex="-1" aria-hidden="true" class="absolute inset-0 bg-scrim lg:hidden" onclick={onclose}></button>
	<div class="relative flex h-full w-[92%] max-w-[380px] flex-col border-l border-line bg-surface lg:w-full lg:max-w-none">
		<div class="border-b border-line px-4 pb-3 pt-4">
			<div class="flex items-center justify-between">
				<h2 class="font-semibold">{t('panel.title')}</h2>
				<button bind:this={closeBtn} type="button" class="-mr-2 grid size-11 place-items-center text-muted" aria-label={t('panel.close')} onclick={onclose}><X class="size-5" aria-hidden="true" /></button>
			</div>
			<div class="mt-1 flex items-center gap-1">
				<button type="button" class="grid size-11 place-items-center rounded-lg text-muted disabled:opacity-40" aria-label={t('entries.previous_month')} disabled={!period.month} onclick={() => shiftMonth(-1)}><ChevronLeft class="size-5" aria-hidden="true" /></button>
				<div class="flex flex-1 items-center justify-center gap-2 text-sm">
					{#if period.month}<span class="px-1 py-2 text-muted">{neighbourMonth(-1, i18n.lang)}</span>{/if}
					<span class="whitespace-nowrap rounded-full bg-acc px-4 py-2 font-semibold text-white">{rangeLabel(i18n.lang)}</span>
					{#if period.month}<span class="px-1 py-2 text-muted">{neighbourMonth(1, i18n.lang)}</span>{/if}
				</div>
				<button type="button" class="grid size-11 place-items-center rounded-lg text-muted disabled:opacity-40" aria-label={t('entries.next_month')} disabled={!period.month} onclick={() => shiftMonth(1)}><ChevronRight class="size-5" aria-hidden="true" /></button>
			</div>
			<div class="mt-2 flex gap-1 rounded-lg bg-surface2 p-1 text-sm font-medium">
				<button type="button" class={seg(!!period.month)} aria-pressed={!!period.month} onclick={showMonth}>{t('panel.mode_month')}</button>
				<button type="button" class={seg(!period.month)} aria-pressed={!period.month} onclick={showRange}>{t('panel.mode_range')}</button>
			</div>
			<p class="num mt-2 text-center text-sm text-muted">{rangeNumeric()}</p>
			{#if !period.month}
				<div class="mt-2 flex gap-2 text-sm">
					<label class="flex flex-1 flex-col gap-1">{t('panel.from')}<input class={date} type="date" bind:value={from} oninput={editRange} /></label>
					<label class="flex flex-1 flex-col gap-1">{t('panel.to')}<input class={date} type="date" bind:value={until} oninput={editRange} /></label>
				</div>
				{#if rangeProblem}<p role="alert" class="mt-2 text-sm text-exp">{t(rangeProblem === 'order' ? 'panel.range_order' : 'panel.range_long')}</p>{/if}
			{/if}
		</div>
		<div class="min-h-0 flex-1 overflow-y-auto">
			<!-- First in the scrolling area, above the loading and error messages, so it never moves while the accounts load. On a phone the top bar has no room for this toggle; from lg up it stays there. It is a setting, not an account, so it sits outside the sortable list. -->
			<div class="px-2 pt-1 lg:hidden"><div class="flex min-h-14 items-center gap-3 border-b border-line px-2">
				<span class="flex-1 font-semibold">{t('header.show_planned')}</span>
				<button type="button" role="switch" aria-checked={period.includePlanned} aria-label={t('header.show_planned')} class="grid h-11 w-12 shrink-0 place-items-center" onclick={togglePlanned}>
					<span class="relative h-6 w-11 rounded-full {period.includePlanned ? 'bg-incf' : 'border border-line bg-surface2'}"><span class="absolute top-0.5 size-5 rounded-full bg-white shadow {period.includePlanned ? 'right-0.5' : 'left-0.5'}"></span></span>
				</button>
			</div></div>
		{#if !loaded}<div class="p-4"><Loader label={t('common.loading')} /></div>{:else if loadError}<p role="status" class="p-4 text-sm text-muted">{loadError}</p>{:else if !live.length}<p class="p-4 text-sm text-muted">{t('panel.empty')}</p>{/if}
			{#if offlineMode && loaded && !loadError && offlineState.coverage?.lastSuccessfulAt && offlineState.cachedProfile}<p class="px-4 pt-2 text-xs text-muted">{t('offline.accounts_as_of', { date: offlineTimestamp(offlineState.coverage.lastSuccessfulAt, offlineState.cachedProfile.timezone, i18n.lang) })}</p>{/if}
			<div class="px-2 pb-1 lg:pt-1">
				{#if live.length}
					<div class="flex min-h-14 items-center gap-3 border-b border-line px-2">
						<span class="flex-1 font-semibold">{t('panel.all_accounts')}</span>
						<button type="button" role="switch" aria-checked={allOn} aria-label={t('panel.include_all')} disabled={offlineMode} class="grid h-11 w-12 shrink-0 place-items-center disabled:opacity-50" onclick={() => setExcluded(allOn ? live.map((a) => a.id) : [])}>
							<span class="relative h-6 w-11 rounded-full {allOn ? 'bg-incf' : 'border border-line bg-surface2'}"><span class="absolute top-0.5 size-5 rounded-full bg-white shadow {allOn ? 'right-0.5' : 'left-0.5'}"></span></span>
						</button>
					</div>
					<SortableList items={live} onreorder={reorder} disabled={offlineMode} rowClass={(a) => `min-h-14 px-1 ${period.excluded.includes(a.id) ? 'opacity-60' : ''}`}>
						{#snippet children(a)}
							{@const Icon = icon(a)}
							<span class="grid size-9 shrink-0 place-items-center rounded-lg bg-surface2 text-muted"><Icon class="size-5" aria-hidden="true" /></span>
							<span class="min-w-0 flex-1">
								<span class="flex items-center gap-1.5 text-[15px]"><span class="break-words leading-tight">{a.name}</span>{#if a.shared}<span class="text-acct" role="img" aria-label={t('accounts.shared')}><Users class="size-4" aria-hidden="true" /></span>{/if}</span>
								<span class="num block text-xs {a.balance.startsWith('-') ? 'text-exp' : 'text-muted'}">{formatMoney(a.balance, a.currency, i18n.lang)}</span>
								{#if a.balance_main && summary.data}<span class="num block text-xs text-muted">≈ {t('panel.in_main', { amount: formatMoney(a.balance_main, summary.data.currency, i18n.lang) })}</span>{/if}
							</span>
						{/snippet}
						{#snippet trailing(a)}
							{@const on = !period.excluded.includes(a.id)}
							<button type="button" role="switch" aria-checked={on} aria-label={t('panel.include', { name: a.name })} disabled={offlineMode} class="grid h-11 w-12 shrink-0 place-items-center disabled:opacity-50" onclick={() => toggleAccount(a.id)}>
								<span class="relative h-6 w-11 rounded-full {on ? 'bg-incf' : 'border border-line bg-surface2'}"><span class="absolute top-0.5 size-5 rounded-full bg-white shadow {on ? 'right-0.5' : 'left-0.5'}"></span></span>
							</button>
						{/snippet}
					</SortableList>
					{#if !offlineMode}<p class="mt-2 flex items-start gap-1.5 px-2 text-xs text-muted"><GripVertical class="mt-0.5 size-3.5 shrink-0" aria-hidden="true" />{t('accounts.reorder_hint_all')}</p>{/if}
					{#if period.excludedFailed}<p role="alert" class="mt-2 px-2 text-sm text-exp">{t('panel.excluded_failed')}</p>{/if}
					{#if orderError}<p role="alert" class="mt-2 px-2 text-sm text-exp">{orderError}</p>{/if}
				{/if}
			</div>
		</div>
		<div class="flex gap-2 border-t border-line p-3">
			<button type="button" class="flex min-h-11 flex-1 items-center justify-center gap-2 rounded-lg border border-line px-3 text-sm font-medium disabled:opacity-50" disabled={offlineMode || live.filter((a) => a.access !== 'view').length < 2} onclick={() => (transfer = true)}><ArrowLeftRight class="size-4" aria-hidden="true" />{t('panel.add_transfer')}</button>
			<a href="/settings?tab=accounts" class="flex min-h-11 items-center gap-2 px-3 text-sm font-medium text-acct"><Pencil class="size-4" aria-hidden="true" />{t('panel.edit_accounts')}</a>
		</div>
	</div>
</div>

{#if transfer}<TransferForm accounts={live.filter((a) => a.access !== 'view')} timezone={me.timezone} onclose={() => (transfer = false)} onsaved={saved} />{/if}
