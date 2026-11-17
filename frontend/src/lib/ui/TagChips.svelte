<script lang="ts">
	import Loader from './Loader.svelte';
	import { Hash, Plus, Search, X } from '@lucide/svelte';
	import { errorText, t } from '#lib/i18n.svelte.ts';
	import { ngramMatch, sameName } from '#lib/ngram.ts';
	import { codeOf, type Schemas } from '#lib/api.ts';

	let { tags, selected = $bindable([]), disabled = false, oncreate }: { tags: Schemas['TagOut'][]; selected: string[]; disabled?: boolean; oncreate: (name: string) => Promise<Schemas['TagOut']> } = $props();
	let draft = $state(''),
		error = $state(''),
		busy = $state(false);

	function toggle(id: string) {
		selected = selected.includes(id) ? selected.filter((s) => s !== id) : [...selected, id];
	}
	const name = $derived(draft.trim());
	const shown = $derived(name ? tags.filter((tag) => ngramMatch(tag.name, name)) : tags);
	const exact = $derived(tags.some((tag) => sameName(tag.name, name)));

	async function add(event: KeyboardEvent) {
		if (event.key !== 'Enter') return;
		event.preventDefault(); // Enter must not submit the form
		if (!name || busy) return;
		busy = true;
		error = '';
		try {
			// Exact name or a new tag: fuzzy matches are picked by tapping, so a typo never selects the wrong tag.
			const tag = tags.find((tag) => sameName(tag.name, name)) ?? (await oncreate(name));
			if (!selected.includes(tag.id)) selected = [...selected, tag.id];
			draft = '';
		} catch (err) {
			error = errorText(codeOf(err)); // the typed name stays, so a retry is one Enter away
		} finally {
			busy = false;
		}
	}
	async function create() {
		if (busy) return;
		busy = true;
		error = '';
		try {
			const tag = await oncreate(name);
			if (!selected.includes(tag.id)) selected = [...selected, tag.id];
			draft = '';
		} catch (err) {
			error = errorText(codeOf(err));
		} finally {
			busy = false;
		}
	}
</script>

<div class="flex min-h-11 items-center rounded-lg bg-surface2 pl-3 text-sm focus-within:outline focus-within:outline-2 focus-within:outline-acct">
	<label class="flex min-w-0 flex-1 items-center gap-2">
		{#if busy}<Loader size="sm" />{:else}<Search class="size-4 text-muted" aria-hidden="true" />{/if}
		<input {disabled} aria-label={t('entry.new_tag')} placeholder={t('entry.tag_placeholder')} maxlength="40" class="min-h-11 min-w-0 flex-1 bg-transparent !outline-none placeholder:text-muted" bind:value={draft} onkeydown={add} />
	</label>
	{#if draft}<button type="button" class="grid size-11 place-items-center text-muted" aria-label={t('entry.tag_clear')} onclick={() => (draft = '')}><X class="size-4" aria-hidden="true" /></button>{/if}
</div>
{#if name}<p class="mt-2 text-xs text-muted">{shown.length ? t('entry.tag_pick') : t('entry.tag_none', { name })}</p>{/if}
<div class="mt-3 flex flex-wrap gap-2">
	{#each shown as tag (tag.id)}
		{@const on = selected.includes(tag.id)}
		<button type="button" {disabled} aria-pressed={on} onclick={() => toggle(tag.id)} class="inline-flex min-h-11 items-center gap-1.5 rounded-full px-3 text-sm {on ? 'bg-surface2 ring-2 ring-acc' : 'bg-surface2 text-muted'}">
			<Hash class="size-4 text-muted" aria-hidden="true" />{tag.name}{#if on}<X class="-mr-1 size-3.5 text-muted" aria-hidden="true" />{/if}
		</button>
	{/each}
	{#if name && !exact}
		<button type="button" {disabled} onclick={create} class="inline-flex min-h-11 items-center gap-1.5 rounded-full border border-dashed border-acct px-3 text-sm font-medium text-acct"><Plus class="size-4" aria-hidden="true" />{t('entry.tag_create', { name })}</button>
	{/if}
</div>
{#if error}<p role="alert" class="mt-2 text-sm text-exp">{error}</p>{/if}
