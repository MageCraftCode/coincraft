<script lang="ts">
	import { ChevronDown, Landmark } from '@lucide/svelte';
	import type { Schemas } from '#lib/api.ts';
	import { row } from './formStyles.ts';

	let { label, value = $bindable(), accounts, disabled }: { label: string; value: string; accounts: Schemas['AccountOut'][]; disabled: boolean } = $props();
</script>

<label class="{row} relative focus-within:outline focus-within:outline-2 focus-within:outline-acct"><Landmark class="size-5 text-muted" aria-hidden="true" />
	<select aria-label={label} required {disabled} class="-mr-3 min-h-11 min-w-0 flex-1 appearance-none bg-transparent pr-9 !outline-none" bind:value>{#each accounts as a (a.id)}<option value={a.id}>{a.name} · {a.currency}</option>{/each}</select>
	<ChevronDown class="pointer-events-none absolute right-3 size-4 text-muted" aria-hidden="true" />
</label>
