<script lang="ts" module>
	let fromDrawer = false;
</script>

<script lang="ts">
	import type { Snippet } from 'svelte';
	import { onMount, tick } from 'svelte';
	import { CalendarClock, CalendarDays, ChevronDown, ChevronLeft, ChevronRight, Menu, Search, SlidersHorizontal, X } from '@lucide/svelte';
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import { ApiError, ok, readShellProfile } from '#lib/api.ts';
	import { canContinueRecovery, connectivity, currentSessionEpoch, hintConnectivity, invalidateConnectionSession, isCurrentSession, registerApiRecovery, registerSessionCancellation, reportAuthentication, serverProfileRequired, type AuthReachability } from '#lib/connectivity.svelte.ts';
	import { i18n, setLang, t } from '#lib/i18n.svelte.ts';
	import { me, setFabSide } from '#lib/me.svelte.ts';
	import { formatMoney } from '#lib/money.ts';
	import { BRAND } from '#lib/brand.ts';
	import { excludedSnapshot, initPeriod, loadExcluded, panelRequest, period, rangeLabel, rangeText, shiftMonth, togglePlanned } from '#lib/period.svelte.ts';
	import { activateServerProfile, preparedOfflineProfile, refreshRollingOffline } from '#lib/offline/repository.ts';
	import { offlineState } from '#lib/offline/state.svelte.ts';
	import { onOfflineInvalidation } from '#lib/offline/db.ts';
	import { loadSummary, resetSummary, summary } from '#lib/summary.svelte.ts';
	import { applyTheme } from '#lib/theme.ts';
	import AccountsPanel from './AccountsPanel.svelte';
	import Bell from './Bell.svelte';
	import ConnectionStatus from './ConnectionStatus.svelte';
	import Fab from './Fab.svelte';
	import Logo from './Logo.svelte';
	import Nav from './Nav.svelte';

	// `period` turns on the header's period/accounts controls; `onwrite` lets the page reload after a transfer.
	let { title, fab = null, period: withPeriod = false, allTime = false, monthNav = true, children, right, search, onwrite }: { title: string; fab?: 'expense' | 'income' | null; period?: boolean; allTime?: boolean; monthNav?: boolean; children: Snippet; right?: Snippet; search?: Snippet; onwrite?: () => void } = $props();

	let open = $state(false),
		panelOpen = $state(false),
		offline = $state(false),
		menuBtn = $state<HTMLButtonElement>(),
		closeBtn = $state<HTMLButtonElement>(),
		heading = $state<HTMLHeadingElement>();

	async function toggle(next: boolean) {
		open = next;
		await tick();
		(next ? closeBtn : menuBtn)?.focus();
	}
	// A 401 here sends the visitor to /login (inside the client).
	type MeResult = AuthReachability;
	let meRequest: Promise<MeResult> | null = null;
	let meController: AbortController | null = null;
	const loadMe = () => {
		if (meRequest) return meRequest;
		let request!: Promise<MeResult>;
		const epoch = currentSessionEpoch();
		const controller = new AbortController();
		meController = controller;
		const unregisterCancellation = registerSessionCancellation(() => controller.abort());
		request = (async () => {
			const current = () => isCurrentSession(epoch);
			const timeout = setTimeout(() => controller.abort(), 3500);
			try {
				const excludedAt = excludedSnapshot();
				const m = await ok(readShellProfile(controller.signal));
				if (!current()) return 'unconfirmed';
				// The instance requires two-factor and this user has none: nothing else is offered.
				if (m.two_factor_required) void goto('/setup-2fa');
				setLang(m.language);
				applyTheme(m.theme === 'light' ? 'light' : 'dark');
				me.id = m.id;
				me.email = m.email;
				me.display_name = m.display_name;
				me.timezone = m.timezone;
				me.monthStartDay = m.month_start_day;
				setFabSide(m.fab_side);
				initPeriod(m.timezone, m.month_start_day);
				loadExcluded(m.hidden_accounts, excludedAt);
				void activateServerProfile(m, epoch)
					.then((enabled) => enabled && current() && navigator.onLine ? refreshRollingOffline({
						userId: m.id,
						display_name: m.display_name,
						hidden_accounts: [...m.hidden_accounts],
						language: m.language,
						main_currency: m.main_currency,
						month_start_day: m.month_start_day,
						theme: m.theme,
						timezone: m.timezone
					}) : false)
					.catch((storageError) => {
						offlineState.error = 'storage';
						console.error('Offline profile activation failed', storageError);
					});
				reportAuthentication('loaded');
				return 'loaded';
			} catch (error) {
				const result =
					error instanceof ApiError && error.status >= 500
						? 'serverUnavailable'
						: error instanceof ApiError && (error.status === 401 || error.status === 403)
							? 'signInRequired'
							: error instanceof ApiError && error.status >= 400
								? 'unconfirmed'
								: 'offline';
				if (current()) {
					if (!(error instanceof ApiError && error.status < 500) && !serverProfileRequired()) {
						try {
							const cached = await preparedOfflineProfile();
							if (cached && current()) {
								me.id = cached.userId;
								me.display_name = cached.display_name;
								me.timezone = cached.timezone;
								me.monthStartDay = cached.month_start_day;
								setLang(cached.language);
								applyTheme(cached.theme === 'light' ? 'light' : 'dark');
								initPeriod(cached.timezone, cached.month_start_day);
								loadExcluded(cached.hidden_accounts);
							}
						} catch (storageError) {
							offlineState.error = 'storage';
							console.error('Offline profile bootstrap failed', storageError);
						}
					}
					if (error instanceof ApiError && error.status === 401 && error.code === 'unauthorized') {
						void goto(location.pathname.startsWith('/oauth/') ? `/login?next=${encodeURIComponent(location.pathname + location.search)}` : '/login');
					}
					if (error instanceof ApiError && error.status === 403 && error.code === 'totp_required_by_policy' && !location.pathname.startsWith('/setup-2fa')) {
						void goto('/setup-2fa');
					}
					reportAuthentication(result);
				}
				return result;
			} finally {
				clearTimeout(timeout);
				unregisterCancellation();
				if (meController === controller) meController = null;
				if (meRequest === request) meRequest = null;
			}
		})();
		meRequest = request;
		return request;
	};
	// Only real pages mount a Shell, so the 404 page never calls /me.
	$effect(() => {
		if (me.loaded) return;
		me.loaded = true;
		void loadMe();
	});
	// Re-reads when the period or the excluded accounts change; the nav totals come from it on every page.
	$effect(() => {
		me.id;
		void loadSummary();
	});
	// The controls wait for the period: it is set once /me has given the timezone.
	const showPeriod = $derived((withPeriod || allTime) && !!(period.month || period.from));
	// A page's "show hidden accounts" button; requests made before this Shell mounted are not replayed.
	let seenRequest = panelRequest.n;
	$effect(() => {
		if (panelRequest.n !== seenRequest) {
			seenRequest = panelRequest.n;
			panelOpen = true;
		}
	});
	const offlineMode = $derived(offline || connectivity.status === 'offline' || connectivity.status === 'serverUnavailable');
	// Only a screen opened while unreachable is replaced: one failed call must not unmount a form and its error.
	let reached = $state(false);
	$effect(() => {
		if (connectivity.status === 'online') reached = true;
	});
	const offlineRouteUnsupported = $derived(offlineMode && !reached && !['/', '/entries', '/expenses', '/incomes'].includes(page.url.pathname));
	const subtitle = $derived(`${period.excluded.length ? t('panel.custom') : t('panel.all_accounts')}${monthNav || allTime ? ` / ${allTime ? t('period.all_time') : rangeText(i18n.lang)}` : ''}`);
	const money = (v: string) => formatMoney(v, summary.data!.currency, i18n.lang);
	const totals = $derived(
		summary.data ? { net: (/^-|^0(\.0+)?$/.test(summary.data.left) ? '' : '+') + money(summary.data.left), expenses: money(summary.data.expenses), income: money(summary.data.incomes) } : {}
	);
	async function closePanel() {
		panelOpen = false;
		await tick();
		// The phone and desktop toggles are CSS-hidden alternatives: focus the one that is laid out.
		[...document.querySelectorAll<HTMLElement>('header button[aria-controls="accounts-panel"]')].find((b) => b.offsetParent)?.focus();
	}
	// Every page mounts its own Shell, so a drawer link remounts it: the flag carries "came from the drawer" over.
	onMount(() => {
		const unsubscribeOffline = onOfflineInvalidation((message) => {
			if (message.type === 'identity' && me.id && message.userId !== me.id) {
				invalidateConnectionSession();
				resetSummary();
				me.id = '';
				me.email = '';
				me.display_name = '';
				me.loaded = true;
				void goto('/login');
			} else if (message.type === 'cleared' && message.userId === me.id) {
				invalidateConnectionSession();
				resetSummary();
				me.id = '';
				me.email = '';
				me.display_name = '';
				me.loaded = true;
				void goto('/login');
			} else if (message.type === 'opted-out' && message.userId === me.id) {
				resetSummary();
			}
		});
		let wasOnline = navigator.onLine;
		offline = !wasOnline;
		let recovery = 0;
		let recovering = false;
		let connectivityTimer: ReturnType<typeof setInterval> | undefined;
		let retryTimer: ReturnType<typeof setTimeout> | undefined;
		let cancelRetry: (() => void) | undefined;
		const cancelRecovery = () => {
			recovery++;
			recovering = false;
			cancelRetry?.();
			if (retryTimer) clearTimeout(retryTimer);
			retryTimer = undefined;
			cancelRetry = undefined;
		};
		const waitForRetry = () =>
			new Promise<void>((resolve) => {
				const finish = () => {
					if (retryTimer) clearTimeout(retryTimer);
					retryTimer = undefined;
					cancelRetry = undefined;
					resolve();
				};
				retryTimer = setTimeout(finish, 300);
				cancelRetry = finish;
			});
		const recover = async (mine: number, apiProven: boolean, epoch: number, profileLoaded = false) => {
			try {
				let result: MeResult = profileLoaded ? 'loaded' : await loadMe();
				if (mine !== recovery || !canContinueRecovery(epoch, apiProven, navigator.onLine)) return;
				if (result === 'offline' || result === 'serverUnavailable') {
					await waitForRetry();
					if (mine !== recovery || !canContinueRecovery(epoch, apiProven, navigator.onLine)) return;
					result = await loadMe();
				}
				if (mine !== recovery || !canContinueRecovery(epoch, apiProven, navigator.onLine) || result !== 'loaded') return;
				void loadSummary();
				onwrite?.();
			} finally {
				if (mine === recovery) recovering = false;
			}
		};
		// Loads that failed while offline would otherwise stay on their error until a manual Retry.
		const reload = (apiProven = false, epoch = currentSessionEpoch(), profileLoaded = false) => {
			if (recovering) return;
			recovering = true;
			void recover(++recovery, apiProven, epoch, profileLoaded);
		};
		const unregisterApiRecovery = registerApiRecovery((epoch, profileLoaded) => {
			if (isCurrentSession(epoch)) reload(true, epoch, profileLoaded);
		});
		const sampleConnectivity = () => {
			const online = navigator.onLine;
			const changed = online !== wasOnline;
			const reconnected = online && !wasOnline;
			wasOnline = online;
			offline = !online;
			if (changed) hintConnectivity(loadMe);
			if (!online) cancelRecovery();
			else if (reconnected) reload();
		};
		const stopConnectivitySampling = () => {
			if (connectivityTimer) clearInterval(connectivityTimer);
			connectivityTimer = undefined;
		};
		const startConnectivitySampling = () => {
			if (!connectivityTimer && document.visibilityState === 'visible') {
				connectivityTimer = setInterval(sampleConnectivity, 1000);
			}
		};
		// A start day (or zone) changed on another device or tab: the period bounds shown here would be stale.
		const visibilityChanged = () => {
			if (document.visibilityState === 'visible') {
				sampleConnectivity();
				if (navigator.onLine) reload();
				else void loadMe();
				startConnectivitySampling();
			} else stopConnectivitySampling();
		};
		document.addEventListener('visibilitychange', visibilityChanged);
		window.addEventListener('online', sampleConnectivity);
		window.addEventListener('offline', sampleConnectivity);
		if (fromDrawer) {
			fromDrawer = false;
			heading?.focus();
		}
		startConnectivitySampling();
		return () => {
			unsubscribeOffline();
			cancelRecovery();
			unregisterApiRecovery();
			if (meRequest) {
				meController?.abort();
				me.loaded = false;
			}
			stopConnectivitySampling();
			document.removeEventListener('visibilitychange', visibilityChanged);
			window.removeEventListener('online', sampleConnectivity);
			window.removeEventListener('offline', sampleConnectivity);
		};
	});
</script>

<svelte:head><title>{title} · {BRAND}</title></svelte:head>
<svelte:window onkeydown={(e) => open && e.key === 'Escape' && toggle(false)} />

<div class={open ? 'fixed inset-0 z-40 lg:static' : 'hidden lg:block'}>
	<button type="button" tabindex="-1" aria-hidden="true" class="absolute inset-0 bg-scrim lg:hidden" onclick={() => toggle(false)}></button>
	<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_noninteractive_element_interactions (bubbling from the links; Enter on a link also fires click) -->
	<aside onclick={(e) => (fromDrawer = !!(e.target as Element).closest('a'))} class="absolute inset-y-0 left-0 flex w-[300px] max-w-[85%] flex-col border-r border-line bg-side lg:fixed lg:z-20 lg:w-60 lg:max-w-none">
		<div class="flex shrink-0 items-center justify-between pr-2">
			<div class="flex h-16 items-center gap-2.5 px-4">
				<Logo class="size-8" /><span class="text-lg font-semibold tracking-tight">{BRAND}</span>
			</div>
			<button bind:this={closeBtn} type="button" class="grid size-11 place-items-center text-muted lg:hidden" aria-label={t('nav.close_menu')} onclick={() => toggle(false)}><X class="size-5" aria-hidden="true" /></button>
		</div>
		<Nav {totals} review={summary.data?.review?.badge} />
	</aside>
</div>

<!-- `inert` while the drawer is open keeps Tab inside it. -->
<div class="flex h-dvh flex-col lg:pl-60" inert={open}>
	<header class="flex min-h-16 shrink-0 items-center gap-0 lg:gap-1 border-b border-line bg-bg px-2 lg:px-6">
		<button bind:this={menuBtn} type="button" class="grid size-11 place-items-center rounded-lg lg:hidden" aria-label={t('nav.open_menu')} aria-expanded={open} onclick={() => toggle(true)}><Menu class="size-6" aria-hidden="true" /></button>
		<Logo class="mr-1 size-7 shrink-0 lg:mr-0" />
		<!-- With the month navigator the title keeps its natural width, except below 1100 px where the header would overflow: there it may shorten. -->
		<div class="min-w-0 flex-1 lg:mr-6 lg:min-w-48 {showPeriod && !allTime && monthNav ? 'lg:flex-none lg:max-[1099px]:min-w-28 lg:max-[1099px]:flex-initial' : ''}">
			<h1 bind:this={heading} {title} tabindex="-1" class="truncate text-lg font-semibold leading-tight outline-none">{title}</h1>
			{#if showPeriod}<button type="button" class="block max-w-full truncate text-left text-xs text-muted lg:hidden" aria-controls="accounts-panel" aria-expanded={panelOpen} onclick={() => (panelOpen = true)}>{subtitle}</button>{/if}
		</div>
		{#if showPeriod && !allTime && monthNav}
			<div class="mr-auto hidden items-center gap-1 lg:flex">
				<button type="button" class="grid size-10 place-items-center rounded-lg text-muted disabled:opacity-40" aria-label={t('header.prev_period')} disabled={!period.month} onclick={() => shiftMonth(-1)}><ChevronLeft class="size-5" aria-hidden="true" /></button>
				<span class="flex min-h-10 items-center gap-2 px-3"><CalendarDays class="size-5" aria-hidden="true" /><span class="flex flex-col"><span class="font-semibold leading-tight">{rangeLabel(i18n.lang)}</span>{#if period.month}<span class="num text-xs leading-tight text-muted" data-testid="period-range">{rangeText(i18n.lang)}</span>{/if}</span></span>
				<button type="button" class="grid size-10 place-items-center rounded-lg text-muted disabled:opacity-40" aria-label={t('header.next_period')} disabled={!period.month} onclick={() => shiftMonth(1)}><ChevronRight class="size-5" aria-hidden="true" /></button>
			</div>
		{/if}
		{#if search}{@render search()}{:else if showPeriod}<button type="button" class="grid size-11 place-items-center rounded-lg text-muted" aria-label={t('header.search')}><Search class="size-5" aria-hidden="true" /></button>{/if}
		{#if showPeriod}
			<button type="button" class="grid size-11 place-items-center rounded-lg text-muted lg:hidden" aria-label={t('panel.title')} aria-controls="accounts-panel" aria-expanded={panelOpen} onclick={() => (panelOpen = true)}><CalendarDays class="size-5" aria-hidden="true" /></button>
			<button type="button" class="hidden flex-col items-start rounded-lg px-3 py-1.5 text-left lg:flex {panelOpen ? 'bg-surface2' : 'hover:bg-surface2'}" aria-controls="accounts-panel" aria-expanded={panelOpen} onclick={() => (panelOpen = !panelOpen)}>
				<span class="flex items-center gap-1.5 text-sm font-semibold"><SlidersHorizontal class="size-4" aria-hidden="true" />{period.excluded.length ? t('panel.custom') : t('panel.all_accounts')}<ChevronDown class="size-4" aria-hidden="true" /></span>
				{#if allTime || !monthNav}<span class="num text-xs text-muted">{allTime ? t('period.all_time') : rangeText(i18n.lang)}</span>{/if}
			</button>
		{/if}
		<button type="button" aria-pressed={period.includePlanned} aria-label={t('header.show_planned')} title={t('header.show_planned')} class="{showPeriod ? 'max-lg:hidden ' : ''}inline-flex min-h-11 min-w-11 shrink-0 items-center justify-center gap-1.5 rounded-lg lg:px-2 {period.includePlanned ? 'bg-surface2 text-acct' : 'text-muted hover:bg-surface2'}" onclick={togglePlanned}>
			<CalendarClock class="size-5" aria-hidden="true" />
			<span class="hidden text-sm font-semibold xl:inline">{t('header.show_planned')}</span>
		</button>
		<ConnectionStatus authCheck={loadMe} />
		<Bell />
	</header>
	{#if offline}<div role="status" class="border-b border-line bg-surface2 px-4 py-2 text-sm text-muted">{t('common.offline')}</div>{/if}
	<div class="relative flex min-h-0 flex-1">
		<main class="min-w-0 flex-1 overflow-y-auto" id="main">
			{#if offlineRouteUnsupported}<section class="mx-auto max-w-2xl p-6 lg:p-10"><h2 class="text-xl font-semibold">{title}</h2><p class="mt-3 rounded-xl border border-line bg-surface p-4 text-sm text-muted">{t('offline.unsupported_route')}</p></section>
			{:else}{@render children()}{/if}
		</main>
		{#if right}<aside class="hidden w-[420px] shrink-0 overflow-y-auto border-l border-line lg:block">{@render right()}</aside>{/if}
		{#if fab}<Fab kind={fab} shifted={showPeriod && panelOpen} onsaved={() => { void loadSummary(); onwrite?.(); }} />{/if}
		{#if showPeriod && panelOpen}<AccountsPanel onclose={closePanel} {onwrite} />{/if}
	</div>
</div>
