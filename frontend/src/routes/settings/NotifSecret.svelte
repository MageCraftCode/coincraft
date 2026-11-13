<script lang="ts">
	import { Lock } from '@lucide/svelte';
	import { client, codeOf } from '#lib/api.ts';
	import { errorText, t } from '#lib/i18n.svelte.ts';
	import Busy from '#lib/ui/Busy.svelte';
	import { busyKey } from '#lib/busy.svelte.ts';
	const bz = busyKey();

	// Write-only like SecretField, in the inline form: the value is sent once and cleared.
	let { id, label, kind, updated, hint, onchange, disabled = false, value = $bindable('') }: { id: string; label: string; kind: 'smtp_password' | 'telegram_bot_token'; updated: string | null; hint?: string; onchange: () => void; value?: string; disabled?: boolean } = $props();
	let editing = $state(false),
		error = $state('');
	// A new `updated` means the secret was saved (here or via the card's Guardar cambios): back to the summary row.
	$effect(() => {
		void updated;
		editing = false;
	});
	async function run(f: () => Promise<unknown>) {
		error = '';
		try {
			await f();
			value = '';
			editing = false;
			onchange();
		} catch (err) {
			error = errorText(codeOf(err));
		}
	}
	const save = (e: SubmitEvent) => {
		e.preventDefault();
		return run(() => client.PUT('/me/secrets/{kind}', { params: { path: { kind } }, body: { value } }));
	};
	const remove = () => run(() => client.DELETE('/me/secrets/{kind}', { params: { path: { kind } } }));
	const link = 'min-h-11 px-3 text-sm font-semibold';
</script>

<div data-kind={kind}>
	<p id="{id}-l" class="mb-1.5 block text-xs font-semibold uppercase tracking-wide text-muted">{label}</p>
	{#if updated && !editing}
		<div class="flex flex-wrap items-center gap-x-3 gap-y-1 rounded-lg border border-line bg-surface2 px-3 min-h-11">
			<span class="inline-flex items-center gap-1.5 text-sm"><Lock class="size-4 text-muted" aria-hidden="true" />{t('notify.secret.set', { date: updated })}</span>
			<span class="ml-auto flex">
				<button type="button" class="{link} text-acct" onclick={() => (editing = true)}>{t('notify.secret.replace')}</button>
				<button type="button" class="{link} text-exp" disabled={bz.is('del')} aria-busy={bz.is('del')} onclick={() => bz.run('del', remove)}><Busy busy={bz.is('del')} label={t('common.working')}>{t('notify.secret.delete')}</Busy></button>
			</span>
		</div>
	{:else}
		<!-- new-password on purpose: with "off" Chrome still autofills the saved login password here. -->
		<form class="flex gap-2" onsubmit={(e) => bz.run('save', () => save(e))}>
			<input type="password" autocomplete="new-password" aria-labelledby="{id}-l" bind:value class="min-h-11 min-w-0 flex-1 rounded-lg border border-line bg-surface2 px-3 text-sm" />
			<button class="min-h-11 rounded-lg border border-line px-4 text-sm font-semibold disabled:opacity-55" disabled={!value || disabled || bz.is('save')} aria-busy={bz.is('save')}><Busy busy={bz.is('save')} label={t('common.saving')}>{t('common.save')}</Busy></button>
			{#if updated}<button type="button" class="{link}" onclick={() => ((editing = false), (value = ''))}>{t('notify.secret.cancel')}</button>{/if}
		</form>
	{/if}
	<p class="mt-1.5 text-xs text-muted">{hint ?? t('notify.secret.hint')}</p>
	{#if error}<p role="alert" class="mt-1 text-sm text-exp">{error}</p>{/if}
</div>
