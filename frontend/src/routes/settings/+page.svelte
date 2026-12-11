<script lang="ts">
	import type { Component } from 'svelte';
	import { Bell, ChevronRight, CircleUser, Info, KeyRound, Mail, KeySquare, Shield, SlidersHorizontal, Sparkles, Tag, Users, Wallet } from '@lucide/svelte';
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import Shell from '#lib/ui/Shell.svelte';
	import Loader from '#lib/ui/Loader.svelte';
	import Tabs from '#lib/ui/Tabs.svelte';
	import { client, ok, type Schemas } from '#lib/api.ts';
	import { t, type Key } from '#lib/i18n.svelte.ts';
	import About from './About.svelte';
	import Accounts from './Accounts.svelte';
	import Admin from './Admin.svelte';
	import Assistant from './Assistant.svelte';
	import BankImport from './BankImport.svelte';
	import Categories from './Categories.svelte';
	import General from './General.svelte';
	import ImportToken from './ImportToken.svelte';
	import Notifications from './Notifications.svelte';
	import Profile from './Profile.svelte';
	import Security from './Security.svelte';
	import Tokens from './Tokens.svelte';

	// eslint-disable-next-line @typescript-eslint/no-explicit-any -- panels take {me, reload} or nothing
	const TABS: [string, Key, Component<any>, Component][] = [
		['profile', 'settings.tab.profile', Profile, CircleUser],
		['general', 'settings.tab.general', General, SlidersHorizontal],
		['security', 'settings.tab.security', Security, Shield],
		['notifications', 'settings.tab.notifications', Notifications, Bell],
		['categories', 'settings.tab.categories', Categories, Tag],
		['accounts', 'settings.tab.accounts', Accounts, Wallet],
		['bank-import', 'settings.tab.bank', BankImport, Mail],
		['assistant', 'settings.tab.assistant', Assistant, Sparkles],
		['import', 'settings.tab.import', ImportToken, KeyRound],
		['tokens', 'settings.tab.tokens', Tokens, KeySquare],
		['admin', 'settings.tab.admin', Admin, Users],
		['about', 'settings.tab.about', About, Info]
	];
	let me = $state<Schemas['MeOut'] | null>(null);
	let version = $state('');
	$effect(() => {
		void client.GET('/health').then((r) => (version = r.data?.version ?? ''));
	});
	const reload = async () => void (me = await ok(client.GET('/me')));
	$effect(() => {
		void reload();
	});
	const visible = $derived(TABS.filter(([k]) => k !== 'admin' || me?.is_admin));
	const tab = $derived(visible.find(([k]) => k === page.url.searchParams.get('tab'))?.[0] ?? 'profile');
	const select = (k: string) => goto(`?tab=${k}`, { replace: true, reset: false });
</script>

<Shell title={t('settings.title')}>
	<div class="mx-auto p-4 lg:flex lg:gap-8 lg:p-8 {tab === 'admin' ? 'max-w-7xl' : 'max-w-5xl'}">
		<div class="mb-4 lg:mb-0 lg:w-60 lg:shrink-0"><Tabs side label={t('settings.tabs')} items={visible.map(([k, label, , icon]) => [k, t(label), icon])} selected={tab} onselect={select} /></div>
		<div class="min-w-0 flex-1 {tab === 'admin' ? 'max-w-5xl' : 'max-w-2xl'}">
		<!-- Every panel stays rendered (hidden when inactive) so each tab's aria-controls resolves; only the active one loads its data. -->
		{#each visible as [k, , Panel] (k)}
			<div role="tabpanel" id="panel-{k}" hidden={tab !== k} aria-labelledby="tab-{k}">
				{#if me && tab === k}<Panel {me} {reload} />{:else if tab === k}<Loader size="lg" label={t('common.loading')} />{/if}
			</div>
		{/each}
		</div>
	</div>
	{#if version && me && tab !== 'about'}<a href="?tab=about" class="mx-auto flex min-h-11 max-w-5xl items-center gap-1.5 px-4 pb-6 text-xs text-muted lg:px-8" data-testid="about"><span class="num">{t('about.version', { version, commit: me.commit.match(/-g([0-9a-f]+)/)?.[1] ?? me.commit })}</span><span class="inline-flex items-center gap-0.5 font-semibold text-acct underline">{t('about.link')}<ChevronRight class="size-3.5" aria-hidden="true" /></span></a>{/if}
</Shell>
