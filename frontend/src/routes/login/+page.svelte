<script lang="ts">
	import { onMount } from 'svelte';
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import { client, codeOf, ok } from '#lib/api.ts';
	import { t, errorText } from '#lib/i18n.svelte.ts';
	import { requireServerProfile } from '#lib/connectivity.svelte.ts';
	import Busy from '#lib/ui/Busy.svelte';
	import { busyKey } from '#lib/busy.svelte.ts';
	const bz = busyKey();
	import Logo from '#lib/ui/Logo.svelte';
	import LoginBackground from '#lib/ui/LoginBackground.svelte';
	import { BRAND } from '#lib/brand.ts';
	const KEY = 'coincraft.login_email';
	// Storage can be blocked (private window, site data off): the form still works without it.
	const stored = (() => {
		try {
			return localStorage.getItem(KEY) ?? '';
		} catch {
			return '';
		}
	})();
	let email = $state(stored),
		remembered = $state(stored !== ''),
		rememberUser = $state(stored !== ''),
		keep = $state(false),
		trust = $state(false),
		password = $state(''),
		totp = $state(''),
		needTotp = $state(false),
		error = $state('');
	let providerEnabled = $state(false);
	let finishingProvider = $state(false);
	let providerCodeRequired = $state(false);

	onMount(() => {
		const oidc = page.url.searchParams.get('oidc');
		if (oidc === 'finish') {
			finishingProvider = true;
			void bz.run('go', finishProvider);
		} else if (oidc === 'failed') {
			error = t('err.oidc_unavailable');
		}
		void ok(client.GET('/auth/oidc')).then((status) => (providerEnabled = status.enabled)).catch(() => {});
	});

	async function startProvider() {
		error = '';
		try {
			const next = page.url.searchParams.get('next') ?? undefined;
			const { url } = await ok(client.POST('/auth/oidc/start', { body: { remember: keep, next } }));
			location.assign(url);
		} catch (err) {
			error = errorText(codeOf(err));
		}
	}

	async function finishProvider() {
		error = '';
		try {
			const { url } = await ok(client.POST('/auth/oidc/finish', { body: { totp_code: providerCodeRequired ? totp : undefined } }));
			requireServerProfile();
			await goto(url, { replaceState: true });
		} catch (err) {
			const code = codeOf(err);
			if (code === 'totp_required') providerCodeRequired = true;
			else {
				error = errorText(code);
				if (code !== 'totp_invalid') finishingProvider = false;
			}
		}
	}

	async function cancelProvider() {
		try {
			await client.POST('/auth/oidc/cancel');
		} catch (err) {
			error = errorText(codeOf(err));
			return;
		}
		finishingProvider = providerCodeRequired = false;
		totp = error = '';
		await goto('/login', { replaceState: true });
	}

	function saveEmail(on: boolean) {
		try {
			if (on) localStorage.setItem(KEY, email);
			else localStorage.removeItem(KEY);
		} catch {
			/* nothing to remember it with */
		}
	}
	function forget() {
		saveEmail(false);
		email = '';
		remembered = rememberUser = false;
	}
	async function submit(e: SubmitEvent) {
		e.preventDefault();
		error = '';
		try {
			await client.POST('/auth/login', { body: { email, password, remember: keep, ...(needTotp ? { totp, trust_device: trust } : {}) } });
			requireServerProfile();
			saveEmail(rememberUser);
			// Back to where the sign-in was asked for (the OAuth consent page); same-site paths only.
			const next = page.url.searchParams.get('next');
			await goto(next?.startsWith('/') && !next.startsWith('//') && !next.startsWith('/\\') ? next : '/');
		} catch (err) {
			const code = codeOf(err);
			if (code === 'totp_required') needTotp = true;
			else error = errorText(code);
		}
	}
</script>

{#snippet check(label: string, hint: string, which: 'user' | 'keep' | 'trust')}
	<label class="flex min-h-11 cursor-pointer items-start gap-3 py-1">
		{#if which === 'user'}<input type="checkbox" class="mt-0.5 size-5 shrink-0 accent-acc" bind:checked={rememberUser} />
		{:else if which === 'keep'}<input type="checkbox" class="mt-0.5 size-5 shrink-0 accent-acc" bind:checked={keep} />
		{:else}<input type="checkbox" class="mt-0.5 size-5 shrink-0 accent-acc" bind:checked={trust} />{/if}
		<span class="text-[15px]">{label}<span class="mt-0.5 block text-xs text-muted">{hint}</span></span>
	</label>
{/snippet}

<svelte:head><title>{t('login.submit')} · {BRAND}</title></svelte:head>

<main class="relative grid min-h-dvh place-items-center overflow-x-hidden px-4 py-8 sm:px-8">
	<LoginBackground />
	<div class="relative z-10 grid w-full max-w-[1020px] items-center gap-8 lg:grid-cols-[minmax(300px,440px)_400px] lg:gap-[min(13vw,180px)]">
		<section class="grid justify-items-center gap-3 text-3xl font-bold md:gap-[18px] md:text-[32px]" aria-label={BRAND}>
			<Logo class="size-26 drop-shadow-[0_0_18px_rgba(197,139,24,.55)] md:size-41" />
			<h1>{BRAND}</h1>
		</section>
		<section class="w-full rounded-2xl border border-line bg-surface p-5 shadow-2xl shadow-black/30 sm:p-8">
			{#if finishingProvider}
				{#if providerCodeRequired}
					<form class="flex flex-col gap-4" onsubmit={(e) => { e.preventDefault(); void bz.run('go', finishProvider); }}>
						<label class="flex flex-col gap-[7px] font-semibold">{t('login.totp')}<input class="min-h-11 rounded-lg border border-line bg-surface2 px-3" autocomplete="one-time-code" required bind:value={totp} /></label>
						{#if error}<p role="alert" class="text-exp">{error}</p>{/if}
						<button class="min-h-11 rounded-lg bg-acc px-3 font-bold text-white" disabled={bz.is('go')}>{t('login.submit')}</button>
						<button type="button" class="self-start text-sm text-acct underline" disabled={bz.is('go')} onclick={() => bz.run('go', cancelProvider)}>{t('common.cancel')}</button>
					</form>
				{:else}
					<p role="status">{t('common.working')}</p>
				{/if}
			{:else}
			<form onsubmit={(e) => bz.run('go', () => submit(e))} class="flex flex-col gap-4">
				<label class="flex flex-col gap-[7px] font-semibold">{t('common.email')}<input class="min-h-11 rounded-lg border border-line bg-surface2 px-3" type="email" autocomplete="username" required bind:value={email} /></label>
				{#if remembered}
					<div class="-mt-2 flex items-center justify-between gap-2 text-sm">
						<span class="text-muted">{t('login.remembered')}</span>
						<button type="button" class="inline-flex min-h-11 items-center whitespace-nowrap px-1 font-semibold text-acct underline" onclick={forget}>{t('login.not_you')}</button>
					</div>
				{/if}
				<label class="flex flex-col gap-[7px] font-semibold">{t('common.password')}<input class="min-h-11 rounded-lg border border-line bg-surface2 px-3" type="password" autocomplete="current-password" required bind:value={password} /></label>
				{#if needTotp}
					<!-- svelte-ignore a11y_autofocus -->
					<label class="flex flex-col gap-[7px] font-semibold">{t('login.totp')}<input class="min-h-11 rounded-lg border border-line bg-surface2 px-3" inputmode="numeric" autocomplete="one-time-code" required autofocus bind:value={totp} /></label>
				{/if}
				{#if needTotp}
					<div class="rounded-xl bg-surface2 p-3">{@render check(t('login.trust'), t('login.trust_hint'), 'trust')}</div>
				{:else}
					<div class="flex flex-col gap-1">
						{@render check(t('login.remember_user'), t('login.remember_user_hint'), 'user')}
						{@render check(t('login.keep'), t('login.keep_hint'), 'keep')}
					</div>
				{/if}
				{#if error}<p role="alert" class="text-exp">{error}</p>{/if}
				<button class="min-h-11 w-full rounded-lg bg-acc px-3 text-base font-bold text-white" aria-busy={bz.is('go')} disabled={bz.is('go')}><Busy busy={bz.is('go')} label={t('common.working')}>{t('login.submit')}</Busy></button>
			</form>
			{#if providerEnabled && !needTotp}
				<button type="button" class="mt-3 min-h-11 w-full rounded-lg border border-line px-3 font-semibold" disabled={bz.is('go')} onclick={() => bz.run('go', startProvider)}>{t('oidc.sign_in')}</button>
			{/if}
			{/if}
		</section>
	</div>
</main>
