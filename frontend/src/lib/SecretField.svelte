<script lang="ts">
	import { client, codeOf } from '#lib/api.ts';
	import { t, errorText } from '#lib/i18n.svelte.ts';
	import Busy from '#lib/ui/Busy.svelte';
	import { busyKey } from '#lib/busy.svelte.ts';
	const bz = busyKey();
	type Kind = 'fx_token' | 'imap_password' | 'smtp_password' | 'telegram_bot_token' | 'import_token';
	let { label, kind, updated, onchange }: { label: string; kind: Kind; updated: string | null; onchange: () => void } = $props();
	// fx_token is the instance's (admin) credential; the others are the caller's own.
	const put = (value: string) => (kind === 'fx_token' ? client.PUT('/admin/settings/fx_token', { body: { value } }) : client.PUT('/me/secrets/{kind}', { params: { path: { kind } }, body: { value } }));
	const del = () => (kind === 'fx_token' ? client.DELETE('/admin/settings/fx_token') : client.DELETE('/me/secrets/{kind}', { params: { path: { kind } } }));
	let value = $state(''),
		editing = $state(false),
		error = $state('');
	async function run(f: () => Promise<unknown>) {
		error = '';
		try {
			await f();
			onchange();
		} catch (err) {
			error = errorText(codeOf(err));
		}
	}
	// Write-only: the value is sent once and cleared; the API only ever answers when it was set.
	const save = (e: SubmitEvent) => {
		e.preventDefault();
		return run(async () => {
			await put(value);
			value = '';
			editing = false;
		});
	};
	const remove = () => run(del);
</script>

<div class="flex flex-col gap-1 border-b py-2" data-kind={kind}>
	<span class="font-medium">{label}</span>
	{#if editing}
		<form class="flex flex-col gap-1" onsubmit={(e) => bz.run('save', () => save(e))}>
			<!-- new-password on purpose: with "off" Chrome still autofills the saved login password here. -->
			<input class="rounded border p-2" type="password" autocomplete="new-password" aria-label={label} bind:value />
			<div class="flex gap-2"><button class="rounded border px-2" disabled={!value || bz.is('save')} aria-busy={bz.is('save')}><Busy busy={bz.is('save')} label={t('common.saving')}>{t('common.save')}</Busy></button><button type="button" class="px-2" onclick={() => ((editing = false), (value = ''))}>{t('common.cancel')}</button></div>
		</form>
	{:else}
		<span class="text-sm text-muted">{updated ? t('secret.set_updated', { date: updated }) : t('secret.not_set')}</span>
		<div class="flex gap-2"><button class="rounded border px-2" onclick={() => (editing = true)}>{updated ? t('common.replace') : t('common.set')}</button>{#if updated}<button class="px-2 text-exp" disabled={bz.is('del')} aria-busy={bz.is('del')} onclick={() => bz.run('del', remove)}><Busy busy={bz.is('del')} label={t('common.working')}>{t('common.delete')}</Busy></button>{/if}</div>
	{/if}
	{#if error}<p role="alert" class="text-exp">{error}</p>{/if}
</div>
