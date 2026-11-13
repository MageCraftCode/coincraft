<script lang="ts">
	import { goto } from '$app/navigation';
	import { client, codeOf } from '#lib/api.ts';
	import { t, errorText } from '#lib/i18n.svelte.ts';
	import Busy from '#lib/ui/Busy.svelte';
	import { busyKey } from '#lib/busy.svelte.ts';
	const bz = busyKey();
	import Logo from '#lib/ui/Logo.svelte';
	import LoginBackground from '#lib/ui/LoginBackground.svelte';
	import { BRAND } from '#lib/brand.ts';
	let email = $state(''),
		password = $state(''),
		totp = $state(''),
		needTotp = $state(false),
		error = $state('');
	async function submit(e: SubmitEvent) {
		e.preventDefault();
		error = '';
		try {
			await client.POST('/auth/login', { body: { email, password, ...(needTotp ? { totp } : {}) } });
			await goto('/');
		} catch (err) {
			const code = codeOf(err);
			if (code === 'totp_required') needTotp = true;
			else error = errorText(code);
		}
	}
</script>

<svelte:head><title>{t('login.submit')} · {BRAND}</title></svelte:head>

<main class="relative grid min-h-dvh place-items-center overflow-x-hidden px-4 py-8 sm:px-8">
	<LoginBackground />
	<div class="relative z-10 grid w-full max-w-[1020px] items-center gap-8 lg:grid-cols-[minmax(300px,440px)_400px] lg:gap-[min(13vw,180px)]">
		<section class="grid justify-items-center gap-3 text-3xl font-bold md:gap-[18px] md:text-[32px]" aria-label={BRAND}>
			<Logo class="size-26 drop-shadow-[0_0_18px_rgba(197,139,24,.55)] md:size-41" />
			<h1>{BRAND}</h1>
		</section>
		<section class="w-full rounded-2xl border border-line bg-surface p-5 shadow-2xl shadow-black/30 sm:p-8">
			<form onsubmit={(e) => bz.run('go', () => submit(e))} class="flex flex-col gap-4">
				<label class="flex flex-col gap-[7px] font-semibold">{t('common.email')}<input class="min-h-11 rounded-lg border border-line bg-surface2 px-3" type="email" autocomplete="username" required bind:value={email} /></label>
				<label class="flex flex-col gap-[7px] font-semibold">{t('common.password')}<input class="min-h-11 rounded-lg border border-line bg-surface2 px-3" type="password" autocomplete="current-password" required bind:value={password} /></label>
				{#if needTotp}
					<!-- svelte-ignore a11y_autofocus -->
					<label class="flex flex-col gap-[7px] font-semibold">{t('login.totp')}<input class="min-h-11 rounded-lg border border-line bg-surface2 px-3" inputmode="numeric" autocomplete="one-time-code" required autofocus bind:value={totp} /></label>
				{/if}
				{#if error}<p role="alert" class="text-exp">{error}</p>{/if}
				<button class="min-h-11 w-full rounded-lg bg-acc px-3 text-base font-bold text-white" aria-busy={bz.is('go')} disabled={bz.is('go')}><Busy busy={bz.is('go')} label={t('common.working')}>{t('login.submit')}</Busy></button>
			</form>
		</section>
	</div>
</main>
