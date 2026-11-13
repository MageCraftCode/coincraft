<script lang="ts">
	import { client, codeOf, ok, type Schemas } from '#lib/api.ts';
	import { errorText, t } from '#lib/i18n.svelte.ts';
	import SecretField from '#lib/SecretField.svelte';
	import Loader from '#lib/ui/Loader.svelte';

	let providers = $state<Schemas['ProviderOut'][]>([]),
		secrets = $state<Schemas['SecretOut'][]>([]),
		error = $state(''),
		loaded = $state(false);
	async function load() {
		error = '';
		try {
			[providers, secrets] = await Promise.all([ok(client.GET('/import/providers')), ok(client.GET('/me/secrets'))]);
			loaded = true;
		} catch (err) {
			if (codeOf(err) !== 'unauthorized') error = errorText(codeOf(err));
		}
	}
	$effect(() => {
		void load();
	});
</script>

{#if error}<p role="alert" class="text-exp">{error}</p>{/if}
{#if !loaded && !error}<Loader label={t('common.loading')} />{/if}
{#each providers as p (p.id)}
	<section class="mb-4" data-provider={p.id}>
		<h2 class="mb-1 font-semibold text-ink">{p.name}</h2>
		<div class="rounded-xl border border-line/60 bg-surface px-4 py-2">
			<SecretField label={t('import.token', { name: p.name })} kind={p.secret_kind as 'import_token'} updated={secrets.find((s) => s.kind === p.secret_kind)?.updated ?? null} onchange={load} />
		</div>
		<div class="mt-2 text-sm text-muted">
			<h3 class="font-semibold text-ink">{t('import_token.help_title')}</h3>
			<ol class="ml-5 mt-1 list-decimal space-y-0.5">
				{#each [1, 2, 3] as n (n)}<li>{t(`import_token.help_${n}` as 'import_token.help_1')}</li>{/each}
			</ol>
			<a class="mt-2 inline-block text-acct underline" href={p.help_url} target="_blank" rel="noopener noreferrer">{t('import_token.help_link')}</a>
		</div>
	</section>
{/each}
<div class="rounded-xl border border-line/60 bg-surface px-4 py-2">
	<SecretField label={t('secret.imap_password')} kind="imap_password" updated={secrets.find((s) => s.kind === 'imap_password')?.updated ?? null} onchange={load} />
</div>
