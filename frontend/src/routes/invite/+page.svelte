<script lang="ts">
	import { goto } from '$app/navigation';
	import { client, codeOf } from '#lib/api.ts';
	import { t, errorText, i18n } from '#lib/i18n.svelte.ts';
	import Busy from '#lib/ui/Busy.svelte';
	import { busyKey } from '#lib/busy.svelte.ts';
	const bz = busyKey();
	import { BRAND } from '#lib/brand.ts';
	// The token lives in the fragment, so it never reaches server logs as part of a URL.
	const token = typeof location === 'undefined' ? '' : location.hash.slice(1);
	let email = $state(''),
		password = $state(''),
		error = $state('');
	async function submit(e: SubmitEvent) {
		e.preventDefault();
		error = '';
		try {
			await client.POST('/auth/accept-invite', { body: { token, email, password, language: i18n.lang } });
			await goto('/');
		} catch (err) {
			error = errorText(codeOf(err));
		}
	}
</script>

<svelte:head><title>{t('invite.title')} · {BRAND}</title></svelte:head>

<main class="mx-auto max-w-sm p-4">
	<h1 class="mb-4 text-2xl font-bold">{t('invite.title')}</h1>
	<form onsubmit={(e) => bz.run('go', () => submit(e))} class="flex flex-col gap-3">
		<label class="flex flex-col">{t('common.email')}<input class="rounded border p-2" type="email" autocomplete="username" required bind:value={email} /></label>
		<label class="flex flex-col">{t('common.password')}<input class="rounded border p-2" type="password" autocomplete="new-password" minlength="12" required bind:value={password} /></label>
		{#if error}<p role="alert" class="text-exp">{error}</p>{/if}
		<button class="rounded bg-emerald-700 p-2 text-white" aria-busy={bz.is('go')} disabled={bz.is('go')}><Busy busy={bz.is('go')} label={t('common.working')}>{t('invite.submit')}</Busy></button>
	</form>
</main>
