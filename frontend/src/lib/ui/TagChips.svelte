<script lang="ts">
	import Loader from './Loader.svelte';
	import { Hash, Plus, X } from '@lucide/svelte';
	import { errorText, t } from '#lib/i18n.svelte.ts';
	import { codeOf, type Schemas } from '#lib/api.ts';

	let { tags, selected = $bindable([]), disabled = false, oncreate }: { tags: Schemas['TagOut'][]; selected: string[]; disabled?: boolean; oncreate: (name: string) => Promise<Schemas['TagOut']> } = $props();
	let draft = $state(''),
		error = $state(''),
		busy = $state(false);

	function toggle(id: string) {
		selected = selected.includes(id) ? selected.filter((s) => s !== id) : [...selected, id];
	}
	async function add(event: KeyboardEvent) {
		if (event.key !== 'Enter') return;
		event.preventDefault(); // Enter must not submit the form
		const name = draft.trim();
		if (!name || busy) return;
		busy = true;
		error = '';
		try {
			const known = tags.find((tag) => tag.name.toLowerCase() === name.toLowerCase());
			const tag = known ?? (await oncreate(name));
			if (!selected.includes(tag.id)) selected = [...selected, tag.id];
			draft = '';
		} catch (err) {
			error = errorText(codeOf(err)); // the typed name stays, so a retry is one Enter away
		} finally {
			busy = false;
		}
	}
</script>

<div class="flex flex-wrap gap-2">
	{#each tags as tag (tag.id)}
		{@const on = selected.includes(tag.id)}
		<button type="button" {disabled} aria-pressed={on} onclick={() => toggle(tag.id)} class="inline-flex min-h-11 items-center gap-1.5 rounded-full px-3 text-sm {on ? 'bg-surface2 ring-2 ring-acc' : 'bg-surface2 text-muted'}">
			<Hash class="size-4 text-muted" aria-hidden="true" />{tag.name}{#if on}<X class="-mr-1 size-3.5 text-muted" aria-hidden="true" />{/if}
		</button>
	{/each}
	<label class="inline-flex min-h-11 items-center gap-1 rounded-full border border-dashed border-line px-3 text-sm text-muted">
		{#if busy}<Loader size="sm" />{:else}<Plus class="size-4" aria-hidden="true" />{/if}
		<input {disabled} aria-label={t('entry.new_tag')} placeholder={t('entry.tag_placeholder')} maxlength="40" class="min-h-11 w-24 bg-transparent outline-none placeholder:text-muted" bind:value={draft} onkeydown={add} />
	</label>
</div>
{#if error}<p role="alert" class="mt-2 text-sm text-exp">{error}</p>{/if}
