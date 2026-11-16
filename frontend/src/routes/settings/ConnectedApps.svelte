<script lang="ts">
	import { Bot, Trash2, TriangleAlert, Unplug } from '@lucide/svelte';
	import { client, codeOf, ok, type Schemas } from '#lib/api.ts';
	import { errorText, t } from '#lib/i18n.svelte.ts';
	import Loader from '#lib/ui/Loader.svelte';
	import Busy from '#lib/ui/Busy.svelte';
	import { busyKey } from '#lib/busy.svelte.ts';
	import TokenDialog from './TokenDialog.svelte';
	const bz = busyKey();

	type Grant = Schemas['GrantOut'];
	let grants = $state<Grant[]>([]),
		loaded = $state(false),
		revoking = $state<Grant | null>(null),
		error = $state('');
	const btn = 'inline-flex min-h-11 items-center justify-center gap-2 rounded-lg px-4 text-sm font-semibold';
	async function load() {
		try {
			grants = await ok(client.GET('/me/oauth-grants'));
			loaded = true;
		} catch (err) {
			if (codeOf(err) !== 'unauthorized') error = errorText(codeOf(err));
		}
	}
	$effect(() => {
		void load();
	});
	async function revoke(g: Grant) {
		error = '';
		try {
			await client.DELETE('/me/oauth-grants/{id}', { params: { path: { id: g.id } } });
			revoking = null;
			await load();
		} catch (err) {
			error = errorText(codeOf(err));
		}
	}
</script>

<div class="rounded-xl border border-line/60 bg-surface p-4 lg:p-6">
	<div class="flex items-start gap-3">
		<span class="grid size-10 shrink-0 place-items-center rounded-lg bg-surface2 text-acct"><Unplug class="size-5" aria-hidden="true" /></span>
		<div class="min-w-0"><h2 class="text-xl font-semibold">{t('settings.apps')}</h2><p class="mt-1 text-sm text-muted">{t('settings.apps.intro')}</p></div>
	</div>
	{#if error && !revoking}<p role="alert" class="mt-3 text-exp">{error}</p>{/if}
	<div class="mt-4">
		{#if !loaded && !error}<Loader label={t('common.loading')} />
		{:else if loaded && !grants.length}
			<p class="rounded-xl bg-surface2 px-4 py-6 text-center text-sm text-muted">{t('settings.apps.empty')}</p>
		{:else}
			<ul class="divide-y divide-line">
				{#each grants as g (g.id)}
					<li class="flex flex-col justify-between gap-3 py-4 first:pt-0 last:pb-0 sm:flex-row sm:items-center">
						<div class="min-w-0 space-y-1.5">
							<p class="flex flex-wrap items-center gap-2 break-words font-semibold"><Bot class="size-4 text-muted" aria-hidden="true" />{g.client_name}<span class="inline-flex items-center rounded-full bg-acc/15 px-2 py-0.5 text-xs font-semibold text-acct">OAuth</span></p>
							<p class="text-sm"><span class="text-muted">{t('settings.tokens.scopes')}:</span> {g.scopes.map((s) => t(`scope.${s as 'read'}`)).join(', ')}</p>
							<p class="text-[13px] text-muted sm:text-sm"><span class="num">{t('settings.apps.connected', { date: g.created })}</span> · <span class="num">{g.last_used ? t('settings.apps.used', { date: g.last_used }) : t('settings.apps.never')}</span></p>
						</div>
						<button type="button" class="{btn} w-full shrink-0 border border-line text-exp sm:w-auto" aria-label={t('settings.apps.revoke_named', { name: g.client_name })} onclick={() => (revoking = g)}><Trash2 class="size-4" aria-hidden="true" />{t('settings.tokens.revoke')}</button>
					</li>
				{/each}
			</ul>
		{/if}
	</div>
</div>

{#if revoking}
	{@const g = revoking}
	<TokenDialog title={t('settings.apps.revoke_title', { name: g.client_name })} icon={TriangleAlert} tone="bg-exp/10 text-exp" onrequestclose={() => (revoking = null)}>
		<p class="text-sm">{t('settings.apps.revoke_body')}</p>
		{#if error}<p role="alert" class="text-sm text-exp">{error}</p>{/if}
		{#snippet actions()}
			<button type="button" class="{btn} border border-line" onclick={() => (revoking = null)}>{t('common.cancel')}</button>
			<button type="button" class="{btn} bg-expf text-white" aria-busy={bz.is('revoke')} disabled={bz.is('revoke')} onclick={() => bz.run('revoke', () => revoke(g))}><Busy busy={bz.is('revoke')} label={t('common.working')}><Trash2 class="size-4" aria-hidden="true" />{t('settings.apps.revoke_go')}</Busy></button>
		{/snippet}
	</TokenDialog>
{/if}
