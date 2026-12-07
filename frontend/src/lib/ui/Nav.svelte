<script lang="ts">
	import { page } from '$app/state';
	import { goto } from '$app/navigation';
	import { ChartColumn, ChartPie, CalendarRange, Download, Inbox, LayoutDashboard, List, LogOut, MapPin, PiggyBank, Settings, TrendingDown, TrendingUp, Upload } from '@lucide/svelte';
	import { client, ok } from '#lib/api.ts';
	import { t, type Key } from '#lib/i18n.svelte.ts';
	import { me } from '#lib/me.svelte.ts';
	import { disablePushHere } from '#lib/push.ts';
	import { invalidateConnectionSession, requireServerProfile } from '#lib/connectivity.svelte.ts';
	import { resetSummary } from '#lib/summary.svelte.ts';
	import { clearOfflineOnSignOut } from '#lib/offline/repository.ts';

	// Period totals and the Review count are optional: absent means nothing is rendered there (no placeholders).
	let shown = $derived(me.display_name || me.email.split('@')[0]);
	let initials = $derived((me.display_name ? shown.split(/\s+/).slice(0, 2).map((w) => w[0]).join('') : me.email.slice(0, 2)).toUpperCase());
	let { totals = {}, review }: { totals?: { net?: string; expenses?: string; income?: string }; review?: number } = $props();

	const items = [
		['/', 'nav.overview', LayoutDashboard, 'net', 'text-inc'],
		['/entries', 'nav.movements', List],
		['/expenses', 'nav.expenses', TrendingDown, 'expenses', 'text-exp'],
		['/graphs/expenses', 'nav.expense_graphs', ChartPie],
		['/incomes', 'nav.incomes', TrendingUp, 'income', 'text-inc'],
		['/graphs/incomes', 'nav.income_graphs', ChartColumn],
		['/budgets', 'nav.budgets', PiggyBank],
		['/planning', 'nav.planning', CalendarRange],
		['/review', 'nav.review', Inbox],
		['/locations', 'nav.locations', MapPin],
		['/export', 'nav.export', Download],
		['/import', 'nav.import', Upload]
	] as const satisfies readonly (readonly [string, Key, unknown, ...unknown[]])[];

	const here = (href: string) => (href === '/' ? page.url.pathname === '/' : page.url.pathname === href || page.url.pathname.startsWith(href + '/'));
	const row = 'relative flex items-center gap-3 px-4 text-[15px]';

	async function signOut() {
		const userId = me.id;
		invalidateConnectionSession();
		requireServerProfile();
		me.loaded = true;
		me.id = '';
		me.email = '';
		me.display_name = '';
		resetSummary();
		await disablePushHere(); // needs the session, so it runs before logout
		try {
			await clearOfflineOnSignOut(userId || undefined);
		} catch (error) {
			console.error('Offline data could not be cleared on sign-out', error);
			window.alert(t('offline.storage_error'));
			return;
		}
		await ok(client.POST('/auth/logout')).catch(() => {});
		await goto('/login');
	}
</script>

{#snippet bar(on: boolean)}
	{#if on}<span class="absolute inset-y-2 left-0 w-1 rounded-r bg-acc"></span>{/if}
{/snippet}

<nav aria-label={t('nav.primary')} class="flex-1 overflow-y-auto py-1">
	{#each items as [href, key, Icon, slot, tone] (href)}
		{@const on = here(href)}
		{@const sub = slot ? totals[slot] : undefined}
		<a {href} aria-current={on ? 'page' : undefined} class="{row} {sub ? 'min-h-14' : 'min-h-11'} {on ? 'bg-surface2 font-semibold text-ink' : 'text-muted hover:text-ink'}">
			{@render bar(on)}<Icon class="size-5 shrink-0" aria-hidden="true" />
			<span class="min-w-0"><span class="block truncate">{t(key)}</span>{#if sub}<span class="num block text-sm {slot === 'net' && /^[-−]/.test(sub) ? 'text-exp' : tone}">{sub}</span>{/if}</span>
			{#if href === '/review' && review}<span class="ml-auto grid h-6 min-w-6 place-items-center rounded-full bg-budf px-1.5 text-xs font-semibold text-white">{review}</span>{/if}
		</a>
	{/each}
</nav>

<div class="border-t border-line py-1">
	<a href="/settings" aria-current={here('/settings') ? 'page' : undefined} class="{row} min-h-11 {here('/settings') ? 'bg-surface2 font-semibold text-ink' : 'text-muted hover:text-ink'}">{@render bar(here('/settings'))}<Settings class="size-5 shrink-0" aria-hidden="true" />{t('nav.settings')}</a>
	{#if me.email}
		<div class="flex min-h-12 items-center gap-3 px-4 text-[15px]">
			<span class="grid size-8 shrink-0 place-items-center rounded-full bg-acc text-sm font-semibold text-white" aria-hidden="true">{initials}</span>
			<span class="block min-w-0 truncate" data-testid="nav-user">{shown}</span>
		</div>
	{/if}
	<button type="button" class="{row} min-h-11 w-full text-left text-muted hover:text-ink" onclick={signOut}><LogOut class="size-5 shrink-0" aria-hidden="true" />{t('nav.sign_out')}</button>
</div>
