<script lang="ts">
	import { client, codeOf, ok, type Schemas } from '#lib/api.ts';
	import { errorText, t } from '#lib/i18n.svelte.ts';
	import Busy from '#lib/ui/Busy.svelte';
	import Loader from '#lib/ui/Loader.svelte';

	let { id, onclose, onsaved }: { id: string; onclose: () => void; onsaved: (out: Schemas['SavedIgnore']) => void } = $props();
	let dialog: HTMLDialogElement;
	let preview = $state<Schemas['IgnorePreview']>();
	let loading = $state(true);
	let moving = $state(false);
	let saving = $state(false);
	let error = $state('');

	$effect(() => {
		dialog.showModal();
		ok(client.GET('/review/bank/{id}/ignore-rule', { params: { path: { id } } }))
			.then((result) => (preview = result))
			.catch((err) => (error = errorText(codeOf(err))))
			.finally(() => (loading = false));
	});

	async function save(event: SubmitEvent) {
		event.preventDefault();
		if (!preview || saving) return;
		saving = true;
		error = '';
		try {
			const out = await ok(client.POST('/review/bank/{id}/ignore-rule', {
				params: { path: { id } },
				body: {
					domain: preview.domain,
					subject: preview.subject,
					previewed_ids: moving ? preview.matches.map((match) => match.id) : []
				}
			}));
			dialog.close();
			onsaved(out);
		} catch (err) {
			error = errorText(codeOf(err));
		} finally {
			saving = false;
		}
	}
</script>

<dialog bind:this={dialog} {onclose} oncancel={(e) => { if (saving) e.preventDefault(); }} aria-labelledby="ignore-rule-title" class="m-auto max-h-[90dvh] w-[min(100%-2rem,28rem)] rounded-xl bg-surface p-0 text-ink shadow-xl backdrop:bg-scrim">
	<form method="dialog" onsubmit={save} class="space-y-4 p-5">
		<h2 id="ignore-rule-title" class="text-lg font-semibold">{t('rules.private_ignore.action')}</h2>
		{#if loading}
			<Loader size="sm" label={t('common.working')} />
		{:else if preview}
			<dl class="space-y-2 rounded-lg bg-surface2 p-3 text-sm">
				<div><dt class="text-muted">{t('rules.private_ignore.domain')}</dt><dd class="break-words font-medium">{preview.domain}</dd></div>
				<div><dt class="text-muted">{t('rules.private_ignore.subject')}</dt><dd class="whitespace-pre-wrap break-words font-medium">{preview.subject}</dd></div>
			</dl>
			{#if preview.built_in_format}
				<p class="text-sm text-muted">{t('rules.private_ignore.built_in')}</p>
			{/if}
			<div>
				<h3 class="text-sm font-semibold">{t(preview.built_in_format ? 'rules.private_ignore.matches_kept' : 'rules.private_ignore.matches', { n: String(preview.matches.length) })}</h3>
				{#if preview.matches.length}
					<ul class="mt-1 max-h-36 divide-y divide-line/60 overflow-auto text-sm">
						{#each preview.matches as match (match.id)}
							<li class="num px-1 py-1.5">{match.received}</li>
						{/each}
					</ul>
					{#if !preview.built_in_format}
						<label class="mt-2 flex min-h-11 items-center gap-2 text-sm">
							<input type="checkbox" class="size-5 shrink-0 accent-[var(--acc)]" bind:checked={moving} disabled={saving} />
							{t('rules.private_ignore.move')}
						</label>
					{/if}
				{/if}
			</div>
		{/if}
		{#if error}<p role="alert" class="text-sm text-exp">{error}</p>{/if}
		<div class="flex flex-col-reverse gap-2 sm:flex-row sm:justify-end">
			<button type="button" class="min-h-11 rounded-lg border border-line px-3 text-sm font-semibold" onclick={() => dialog.close()} disabled={saving}>{t('common.cancel')}</button>
			<button class="min-h-11 rounded-lg bg-acc px-3 text-sm font-semibold text-white disabled:opacity-50" disabled={!preview || saving} aria-busy={saving}>
				<Busy busy={saving} label={t('common.saving')}>{t('rules.private_ignore.save')}</Busy>
			</button>
		</div>
	</form>
</dialog>
