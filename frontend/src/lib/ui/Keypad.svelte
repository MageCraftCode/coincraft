<script lang="ts">
	import Loader from './Loader.svelte';
	import { Check, Delete } from '@lucide/svelte';
	import { t } from '#lib/i18n.svelte.ts';

	let { kind, disabled = false, saving = false, saveDisabled, onkey, ondelete }: { kind: 'expense' | 'income' | 'transfer'; disabled?: boolean; saving?: boolean; saveDisabled: boolean; onkey: (key: string) => void; ondelete: () => void } = $props();
	const key = 'grid min-h-11 place-items-center rounded-xl bg-surface2 text-xl font-medium num active:bg-line disabled:opacity-50 lg:min-h-12';
</script>

<div role="group" aria-label={t('entry.keypad')} class="grid grid-cols-4 grid-rows-4 gap-1.5 px-4 lg:px-5">
	{#each ['1', '2', '3'] as k (k)}<button type="button" class={key} {disabled} onclick={() => onkey(k)}>{k}</button>{/each}
	<button type="button" class={key} {disabled} aria-label={t('entry.delete_digit')} onclick={ondelete}><Delete class="size-6" aria-hidden="true" /></button>
	<button disabled={saveDisabled} aria-busy={saving} aria-label={t('common.save')} class="col-start-4 row-span-3 row-start-2 grid place-items-center rounded-xl text-white disabled:opacity-50 {kind === 'income' ? 'bg-incf' : kind === 'transfer' ? 'bg-acc' : 'bg-expf'}">{#if saving}<Loader size="sm" />{:else}<Check class="size-8" aria-hidden="true" />{/if}</button>
	{#each ['4', '5', '6', '7', '8', '9', ',', '0', '00'] as k (k)}<button type="button" class={key} {disabled} onclick={() => onkey(k)}>{k}</button>{/each}
</div>
