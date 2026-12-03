<script lang="ts">
	import { page } from '$app/state';
	import { client, codeOf, ok } from '#lib/api.ts';
	import { errorText, t } from '#lib/i18n.svelte.ts';

	let busy = $state(false);
	let error = $state('');

	async function confirmIdentity() {
		busy = true;
		error = '';
		try {
			const next = page.url.pathname + page.url.search;
			const { url } = await ok(client.POST('/auth/oidc/reauth', { body: { next } }));
			location.assign(url);
		} catch (err) {
			error = errorText(codeOf(err));
			busy = false;
		}
	}
</script>

<div class="flex flex-col gap-1">
	<button type="button" class="min-h-11 self-start rounded-lg border border-line px-3 text-sm font-semibold" disabled={busy} onclick={confirmIdentity}>{t('oidc.reauth')}</button>
	<p class="text-sm text-muted">{t('oidc.reauth_hint')}</p>
	{#if error}<p role="alert" class="text-sm text-exp">{error}</p>{/if}
</div>
