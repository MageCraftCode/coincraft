<script lang="ts">
	import Loader from '#lib/ui/Loader.svelte';
	import { client, codeOf, ok, type Schemas } from '#lib/api.ts';
	import { errorText, t } from '#lib/i18n.svelte.ts';

	let { entryId, writable, onloaded }: { entryId: string; writable: boolean; onloaded?: (has: boolean) => void } = $props();
	let attachments = $state<Schemas['AttachmentOut'][]>([]),
		error = $state(''),
		uploading = $state(false),
		removing = $state('');

	$effect(() => {
		void load();
	});

	async function load() {
		try {
			attachments = await ok(client.GET('/entries/{id}/attachments', { params: { path: { id: entryId } } }));
			onloaded?.(attachments.length > 0);
		} catch (err) {
			error = errorText(codeOf(err));
		}
	}

	async function upload(event: Event) {
		const input = event.currentTarget as HTMLInputElement;
		error = '';
		uploading = true;
		try {
			for (const file of input.files ?? []) {
				const form = new FormData();
				form.append('file', file);
				const uploaded = await ok(
					client.POST('/entries/{id}/attachments', {
						params: { path: { id: entryId } },
						body: form as never,
						bodySerializer: (body) => body as unknown as BodyInit
					})
				);
				attachments = [...attachments, uploaded];
				onloaded?.(true);
			}
		} catch (err) {
			error = errorText(codeOf(err));
		} finally {
			input.value = '';
			uploading = false;
		}
	}

	async function remove(item: Schemas['AttachmentOut']) {
		error = '';
		removing = item.id;
		try {
			await ok(client.DELETE('/attachments/{id}', { params: { path: { id: item.id } } }));
			await load();
		} catch (err) {
			error = errorText(codeOf(err));
		} finally {
			removing = '';
		}
	}
</script>

<section class="flex flex-col gap-2" aria-labelledby="attachments-title">
	<h3 id="attachments-title" class="font-semibold">{t('attachments.title')}</h3>
	{#if writable}
		<label class="flex flex-col gap-1">{t('attachments.add')}<input type="file" multiple accept="image/jpeg,image/png,image/webp,application/pdf" disabled={uploading} onchange={upload} /></label>
		{#if uploading}<Loader label={t('common.working')} />{/if}
	{/if}
	{#if error}<p role="alert" class="text-exp">{error}</p>{/if}
	{#if attachments.length}
		<ul class="flex flex-wrap gap-3">
			{#each attachments as item, index (item.id)}
				<li class="flex max-w-28 flex-col items-center gap-1 rounded border p-2">
					{#if item.mime.startsWith('image/')}
						<img class="max-h-24 max-w-24 object-contain" src={`/api/attachments/${item.id}`} alt={t('attachments.image', { n: String(index + 1) })} />
					{:else}
						<a class="text-inc underline" href={`/api/attachments/${item.id}`} target="_blank" rel="noreferrer">{t('attachments.pdf', { n: String(index + 1) })}</a>
					{/if}
					{#if writable}<button type="button" disabled={!!removing} class="text-exp disabled:opacity-50" aria-label={t('attachments.delete_named', { n: String(index + 1) })} onclick={() => remove(item)}>{t('common.delete')}</button>{/if}
				</li>
			{/each}
		</ul>
	{:else}
		<p class="text-sm text-muted">{t('attachments.empty')}</p>
	{/if}
</section>
