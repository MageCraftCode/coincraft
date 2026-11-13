<script lang="ts">
	import Busy from '#lib/ui/Busy.svelte';
	import { untrack } from 'svelte';
	import { client, codeOf, ok, type Schemas } from '#lib/api.ts';
	import { errorText, t } from '#lib/i18n.svelte.ts';
	import CategoryGrid from './CategoryGrid.svelte';
	import PlanDialog from './PlanDialog.svelte';
	import TagChips from './TagChips.svelte';

	// Edit plan: category, tags and description for every entry of the plan (the total and N stay: delete and recreate).
	let { plan, entry, categories, tags, oncreatetag, onsaved, onclose }: { plan: Schemas['PlanOut']; entry: Schemas['EntryOut']; categories: Schemas['CategoryOut'][]; tags: Schemas['TagOut'][]; oncreatetag: (name: string) => Promise<Schemas['TagOut']>; onsaved: () => void | Promise<void>; onclose: () => void } = $props();
	let categoryId = $state(untrack(() => entry.category?.id ?? '')),
		tagIds = $state(untrack(() => entry.tags.map((x) => x.id))),
		description = $state(untrack(() => entry.description)),
		error = $state(''),
		busy = $state(false);
	async function save() {
		if (busy) return;
		busy = true;
		error = '';
		try {
			await ok(client.PATCH('/installment-plans/{id}', { params: { path: { id: plan.id } }, body: { category_id: categoryId || null, tag_ids: tagIds, description } }));
			await onsaved();
		} catch (err) {
			error = errorText(codeOf(err));
			busy = false;
		}
	}
	const label = 'mb-2 text-xs font-semibold uppercase tracking-wide text-muted';
</script>

<PlanDialog title={t('inst.edit_title')} {error} {onclose}>
	<p class="text-sm text-muted">{t('inst.edit_intro', { n: String(plan.entries.length) })}</p>
	<div><p class={label}>{t('entries.category')}</p><CategoryGrid {categories} bind:value={categoryId} /></div>
	<div><p class={label}>{t('entries.tags')}</p><TagChips {tags} bind:selected={tagIds} oncreate={oncreatetag} /></div>
	<div><p class={label}>{t('entries.description')}</p><textarea aria-label={t('entries.description')} maxlength="500" class="min-h-20 w-full rounded-lg bg-surface2 px-3 py-3 text-sm" bind:value={description}></textarea></div>
	{#snippet actions()}
		<button type="button" disabled={busy} class="inline-flex min-h-11 items-center justify-center gap-2 rounded-lg bg-acc px-4 text-sm font-semibold text-white disabled:opacity-55" onclick={save} aria-busy={busy}><Busy busy={busy} label={t('common.saving')}>{t('common.save')}</Busy></button>
	{/snippet}
</PlanDialog>
