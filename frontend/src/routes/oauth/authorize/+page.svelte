<script lang="ts">
	import { Bot, CircleAlert, Info } from '@lucide/svelte';
	import { page } from '$app/state';
	import { client, codeOf, ok, type Schemas } from '#lib/api.ts';
	import { t } from '#lib/i18n.svelte.ts';
	import Busy from '#lib/ui/Busy.svelte';
	import Loader from '#lib/ui/Loader.svelte';
	import { busyKey } from '#lib/busy.svelte.ts';
	import Logo from '#lib/ui/Logo.svelte';
	import LoginBackground from '#lib/ui/LoginBackground.svelte';
	import { BRAND } from '#lib/brand.ts';
	const bz = busyKey();

	// The client's authorization request, passed through untouched: the server validates it.
	const request: Record<string, string | undefined> = Object.fromEntries(['response_type', 'client_id', 'redirect_uri', 'code_challenge', 'code_challenge_method', 'state', 'resource'].map((k) => [k, page.url.searchParams.get(k) ?? undefined]));
	const EXTRA = ['entries:write', 'budgets:write', 'delete', 'accounts:write', 'categories:write'] as const;
	let info = $state<Schemas['AuthorizeInfo'] | null>(null),
		failed = $state(false),
		extra = $state<Record<string, boolean>>({}),
		error = $state('');

	$effect(() => {
		client
			.GET('/oauth/authorize', { params: { query: request } })
			.then((r) => (info = r.data ?? null))
			// A dead session already sent the user to /login (and back here afterwards).
			.catch((err) => (failed = codeOf(err) !== 'unauthorized'));
	});

	async function decide(allow: boolean) {
		error = '';
		try {
			const { redirect } = await ok(client.POST('/oauth/authorize', { body: { request, scopes: EXTRA.filter((s) => extra[s]), allow } }));
			// Leaves for the app's own callback; the server checked it belongs to the registered client.
			location.href = redirect;
			await new Promise(() => {});
		} catch (err) {
			error = codeOf(err) === 'unauthorized' ? '' : t('oauth.error');
		}
	}
</script>

<svelte:head><title>{t('oauth.page')} · {BRAND}</title></svelte:head>

<main class="relative grid min-h-dvh place-items-center overflow-x-hidden px-4 py-8 sm:px-8">
	<LoginBackground />
	<div class="relative z-10 grid w-full max-w-[1020px] items-center gap-6 lg:grid-cols-[minmax(240px,380px)_480px] lg:gap-[min(10vw,140px)]">
		<section class="grid justify-items-center gap-3 text-3xl font-bold md:gap-[18px] md:text-[32px]" aria-label={BRAND}>
			<Logo class="size-16 drop-shadow-[0_0_18px_rgba(197,139,24,.55)] md:size-41" />
			<h1>{BRAND}</h1>
		</section>
		<section class="w-full rounded-2xl border border-line bg-surface p-5 shadow-2xl shadow-black/30 sm:p-8">
			<div class="flex flex-col gap-4">
				{#if failed}
					<h2 class="text-2xl font-bold leading-tight">{t('oauth.page')}</h2>
					<div role="alert" class="flex items-start gap-3 rounded-xl border border-exp/50 bg-exp/10 p-3 text-[15px]">
						<CircleAlert class="mt-0.5 size-5 shrink-0 text-exp" aria-hidden="true" />
						<p class="font-medium">{t('oauth.error')}</p>
					</div>
					<a href="/" class="inline-flex min-h-11 w-full items-center justify-center rounded-lg bg-acc px-3 text-base font-bold text-white">{t('oauth.back')}</a>
				{:else if !info}
					<Loader label={t('common.loading')} />
				{:else}
					<h2 class="text-2xl font-bold leading-tight">{t('oauth.title', { name: info.client_name })}</h2>
					<p class="text-[15px]">{t('oauth.wants', { name: info.client_name, email: info.email })}</p>
					<div class="flex items-center gap-3 rounded-xl bg-surface2 p-3">
						<span class="grid size-10 shrink-0 place-items-center rounded-lg bg-surface text-acct"><Bot class="size-5" aria-hidden="true" /></span>
						<div class="min-w-0">
							<p class="break-words font-semibold">{info.client_name}</p>
							<p class="break-all text-xs text-muted">{t('oauth.registered', { host: info.redirect_host })}</p>
						</div>
					</div>
					<fieldset class="flex flex-col">
						<legend class="mb-1 font-semibold">{t('oauth.perms')}</legend>
						{#each ['read', ...EXTRA] as sc (sc)}
							<label class="flex min-h-11 items-start gap-3 py-1 {sc === 'read' ? 'cursor-not-allowed' : 'cursor-pointer'}">
								{#if sc === 'read'}<input type="checkbox" class="mt-0.5 size-5 shrink-0 accent-acc" checked disabled />{:else}<input type="checkbox" class="mt-0.5 size-5 shrink-0 accent-acc" bind:checked={extra[sc]} />{/if}
								<span class="text-[15px]">
									<span class="font-semibold {sc === 'delete' ? 'text-exp' : ''}">{t(`scope.${sc as 'read'}`)}</span>{#if sc === 'read'}<span class="text-xs text-muted"> · {t('scope.always')}</span>{/if}
									<span class="mt-0.5 block text-xs text-muted">{t(`scope.${sc as 'read'}.desc`)}</span>
								</span>
							</label>
						{/each}
					</fieldset>
					<p class="flex items-start gap-2 text-sm text-muted"><Info class="mt-0.5 size-4 shrink-0" aria-hidden="true" /><span>{t('oauth.revoke_hint')}</span></p>
					{#if error}<p role="alert" class="text-exp">{error}</p>{/if}
					<div class="flex flex-col-reverse gap-3 sm:flex-row">
						<button type="button" class="min-h-11 w-full rounded-lg border border-line px-3 text-base font-semibold sm:w-auto sm:px-6" disabled={bz.is('go')} onclick={() => bz.run('deny', () => decide(false))}>{t('common.cancel')}</button>
						<button type="button" class="min-h-11 w-full flex-1 rounded-lg bg-acc px-3 text-base font-bold text-white" aria-busy={bz.is('go')} disabled={bz.is('go')} onclick={() => bz.run('go', () => decide(true))}><Busy busy={bz.is('go')} label={t('common.working')}>{t('oauth.allow')}</Busy></button>
					</div>
				{/if}
			</div>
		</section>
	</div>
</main>
