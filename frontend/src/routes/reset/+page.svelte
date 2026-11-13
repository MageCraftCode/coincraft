<script lang="ts">
	import { client, codeOf } from '#lib/api.ts';
	import { t, errorText } from '#lib/i18n.svelte.ts';
	import Busy from '#lib/ui/Busy.svelte';
	import { busyKey } from '#lib/busy.svelte.ts';
	const bz = busyKey();
	import { BRAND } from '#lib/brand.ts';
	// The token lives in the fragment, so it never reaches server logs as part of a URL.
	const token = typeof location === 'undefined' ? '' : location.hash.slice(1);
	let password = $state(''),
		error = $state(''),
		done = $state(false);
	async function submit(e: SubmitEvent) {
		e.preventDefault();
		error = '';
		try {
			await client.POST('/auth/reset-password', { body: { token, password } });
			done = true;
		} catch (err) {
			error = errorText(codeOf(err));
		}
	}
</script>

<svelte:head><title>{t('reset.title')} · {BRAND}</title></svelte:head>

<main class="mx-auto max-w-sm p-4">
	<h1 class="mb-4 text-2xl font-bold">{t('reset.title')}</h1>
	{#if done}
		<p role="status" class="mb-3">{t('reset.done')}</p>
		<a class="rounded bg-emerald-700 p-2 text-white" href="/login">{t('reset.login')}</a>
	{:else}
	<form onsubmit={(e) => bz.run('go', () => submit(e))} class="flex flex-col gap-3">
		<label class="flex flex-col">{t('reset.password')}<input class="rounded border p-2" type="password" autocomplete="new-password" minlength="12" required bind:value={password} /></label>
		{#if error}<p role="alert" class="text-exp">{error}</p>{/if}
		<button class="rounded bg-emerald-700 p-2 text-white" aria-busy={bz.is('go')} disabled={bz.is('go')}><Busy busy={bz.is('go')} label={t('common.working')}>{t('reset.submit')}</Busy></button>
	</form>
	{/if}
</main>
