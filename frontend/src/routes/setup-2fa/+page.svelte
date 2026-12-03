<script lang="ts">
	import ProviderReauth from '#lib/ui/ProviderReauth.svelte';
	import { onMount } from 'svelte';
	import { CircleAlert, CircleCheck, Download, FileText, LogOut, Shield, ShieldAlert, ShieldCheck, TriangleAlert } from '@lucide/svelte';
	import { goto } from '$app/navigation';
	import { renderSVG } from 'uqr';
	import { client, codeOf, ok, type Schemas } from '#lib/api.ts';
	import { errorText, setLang, t } from '#lib/i18n.svelte.ts';
	import { me } from '#lib/me.svelte.ts';
	import Busy from '#lib/ui/Busy.svelte';
	import { applyTheme } from '#lib/theme.ts';
	import { busyKey } from '#lib/busy.svelte.ts';

	// Shown instead of the app while the instance requires two-factor and this user has none: setup and sign-out only.
	const bz = busyKey();
	let profile = $state<Schemas['MeOut'] | null>(null),
		setup = $state<Schemas['TotpSetup'] | null>(null),
		code = $state(''),
		password = $state(''),
		error = $state(''),
		codes = $state<string[]>([]),
		saved = $state(false),
		copied = $state(false);

	onMount(async () => {
		try {
			profile = await ok(client.GET('/me'));
			setLang(profile.language);
			applyTheme(profile.theme === 'light' ? 'light' : 'dark');
			// Nothing to set up (policy off, or already done): back to the app.
			if (!profile.two_factor_required) return void (await goto('/'));
			setup = await ok(client.POST('/me/totp/setup'));
		} catch (err) {
			if (codeOf(err) !== 'unauthorized') error = errorText(codeOf(err));
		}
	});

	async function enable(e: SubmitEvent) {
		e.preventDefault();
		error = '';
		try {
			codes = (await ok(client.POST('/me/totp/enable', { body: { code: code.trim(), password } }))).recovery_codes;
		} catch (err) {
			error = errorText(codeOf(err));
		}
		// The password never stays in the field, whether the call worked or not.
		password = '';
	}
	async function signOut() {
		await client.POST('/auth/logout').catch(() => {});
		me.loaded = false;
		await goto('/login');
	}
	async function finish() {
		me.loaded = false;
		await goto('/');
	}
	async function copy() {
		await navigator.clipboard?.writeText(codes.join('\n'));
		copied = true;
	}
	function download() {
		const text = t('rc.file', { email: profile?.email ?? '', date: new Date().toISOString().slice(0, 10), codes: codes.join('\n') });
		const a = document.createElement('a');
		a.href = URL.createObjectURL(new Blob([text], { type: 'text/plain' }));
		a.download = 'coincraft-recovery-codes.txt';
		a.click();
		URL.revokeObjectURL(a.href);
	}
	const input = 'min-h-11 w-full rounded-lg border border-line bg-surface2 px-3 text-[15px]';
	const btn = 'inline-flex min-h-11 items-center justify-center gap-2 rounded-lg border border-line px-4 text-sm font-semibold';
</script>

<svelte:head><title>{t('f2.title')}</title></svelte:head>

<div class="flex min-h-dvh flex-col">
	<header class="flex min-h-16 items-center justify-between gap-3 border-b border-line px-4 lg:px-8">
		<span class="flex items-center gap-2 font-semibold"><Shield class="size-5 text-acct" aria-hidden="true" />CoinCraft</span>
		<button type="button" class="inline-flex min-h-11 items-center gap-2 px-2 text-sm text-muted underline" onclick={signOut}><LogOut class="size-4" aria-hidden="true" />{t('f2.signout')}</button>
	</header>
	<main class="grid flex-1 place-items-center p-4">
		<div class="w-full max-w-md space-y-4 rounded-xl border border-line/60 bg-surface p-5 lg:p-6">
			{#if codes.length}
				<div class="flex items-center gap-3">
					<span class="grid size-10 shrink-0 place-items-center rounded-full bg-inc/15 text-inc"><ShieldCheck class="size-5" aria-hidden="true" /></span>
					<h1 class="text-xl font-semibold leading-tight">{t('f2.codes.title')}</h1>
				</div>
				<p class="text-sm text-muted">{t('f2.codes.intro')}</p>
				<p class="sr-only">{t('settings.totp.recovery')}</p>
				<ul class="num grid grid-cols-2 gap-2 rounded-xl bg-surface2 p-3 text-[15px] tracking-wide" data-testid="new-codes">
					{#each codes as c (c)}<li class="rounded-lg border border-line bg-surface px-3 py-2 text-center">{c}</li>{/each}
				</ul>
				<p class="flex gap-2 rounded-lg bg-amber-500/10 px-3 py-2 text-xs"><TriangleAlert class="size-4 shrink-0" aria-hidden="true" /><span>{t('rc.codes.warn')}</span></p>
				<div class="grid gap-2 sm:grid-cols-2">
					<button type="button" class="{btn} bg-surface" onclick={copy}><FileText class="size-4" aria-hidden="true" />{copied ? t('rc.copied') : t('rc.copy')}</button>
					<button type="button" class="{btn} bg-surface" onclick={download}><Download class="size-4" aria-hidden="true" />{t('rc.download')}</button>
				</div>
				<label class="flex min-h-11 items-center gap-3 text-sm"><input type="checkbox" class="size-5 accent-[var(--acc)]" bind:checked={saved} />{t('rc.saved')}</label>
				<button type="button" class="{btn} w-full border-transparent bg-acc text-white disabled:cursor-not-allowed disabled:opacity-40" disabled={!saved} onclick={finish}><CircleCheck class="size-4" aria-hidden="true" />{t('f2.continue')}</button>
			{:else}
				<div class="flex items-center gap-3">
					<span class="grid size-10 shrink-0 place-items-center rounded-full bg-amber-500/15 text-amber-600 dark:text-amber-400"><ShieldAlert class="size-5" aria-hidden="true" /></span>
					<h1 class="text-xl font-semibold leading-tight">{t('f2.title')}</h1>
				</div>
				<p class="text-sm text-muted">{t('f2.intro')}</p>
				<ol class="list-decimal space-y-1.5 pl-5 text-sm"><li>{t('f2.step1')}</li><li>{t('f2.step2')}</li><li>{t('f2.step3')}</li></ol>
				{#if setup}
					<form onsubmit={(e) => bz.run('go', () => enable(e))} class="space-y-4">
						<div class="grid place-items-center">
							<!-- Rendered locally: the secret never leaves the browser. White quiet zone keeps it scannable in dark theme. -->
							<div role="img" aria-label={t('settings.totp.qr_alt')} class="size-40 rounded-lg bg-white p-2 [&>svg]:size-full">{@html renderSVG(setup.otpauth_url, { border: 0, blackColor: '#12151b', whiteColor: '#fff' })}</div>
							<p class="mt-2 text-xs text-muted">{t('f2.cant')} <span class="num tracking-wider" data-testid="totp-secret">{#each setup.secret.match(/.{1,4}/g) ?? [] as g, i (i)}<span class="mr-1 inline-block">{g}</span>{/each}</span></p>
						</div>
						<div>
							<label for="f2-code" class="mb-1.5 block text-sm font-semibold">{t('f2.code')}</label>
							<input id="f2-code" class="{input} num tracking-widest" inputmode="numeric" autocomplete="one-time-code" required disabled={bz.is('go')} bind:value={code} />
						</div>
						<div>
							{#if profile?.has_password}<label for="f2-pw" class="mb-1.5 block text-sm font-semibold">{t('f2.password')}</label>
							<input id="f2-pw" class={input} type="password" autocomplete="current-password" required disabled={bz.is('go')} bind:value={password} />{:else}<ProviderReauth />{/if}
						</div>
						{#if error}<p role="alert" class="flex items-center gap-1.5 text-sm text-exp"><CircleAlert class="size-4 shrink-0" aria-hidden="true" />{error}</p>{/if}
						<button class="{btn} w-full border-transparent bg-acc text-white disabled:opacity-40" disabled={bz.is('go')} aria-busy={bz.is('go')}><Busy busy={bz.is('go')} label={t('common.working')}><ShieldCheck class="size-4" aria-hidden="true" />{t('f2.go')}</Busy></button>
					</form>
				{:else if error}<p role="alert" class="text-sm text-exp">{error}</p>{/if}
			{/if}
		</div>
	</main>
</div>
