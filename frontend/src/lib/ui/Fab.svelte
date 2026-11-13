<script lang="ts">
	import { Plus } from '@lucide/svelte';
	import { t } from '#lib/i18n.svelte.ts';
	import EntryForm from '#lib/EntryForm.svelte';

	let { kind, shifted = false, onsaved }: { kind: 'expense' | 'income'; shifted?: boolean; onsaved: () => void } = $props();
	let open = $state(false);
</script>

<button
	type="button"
	aria-label={t('common.new_entry')}
	onclick={() => (open = true)}
	class="absolute bottom-5 left-4 grid size-14 place-items-center rounded-full text-white shadow-lg shadow-black/30 lg:left-auto {shifted ? 'lg:right-[444px]' : 'lg:right-6'} {kind === 'income' ? 'bg-incf' : 'bg-expf'}"
>
	<Plus class="size-7" aria-hidden="true" />
</button>
{#if open}<EntryForm {kind} {onsaved} onclose={() => (open = false)} />{/if}
