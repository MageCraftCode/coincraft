<script lang="ts">
	import type { Snippet } from 'svelte';
	import Loader from './Loader.svelte';
	import { announce } from '#lib/announce.svelte.ts';
	// Button content: both states share one grid cell, so the button never changes width while busy.
	// The button itself carries aria-busy={busy} and disabled.
	let { busy, label, children }: { busy: boolean; label: string; children: Snippet } = $props();
	$effect(() => {
		if (!busy) return;
		announce.text = label;
		return () => (announce.text = '');
	});
</script>

<span class="grid place-items-center">
	<span class="inline-flex items-center justify-center gap-2 whitespace-nowrap [grid-area:1/1] {busy ? 'invisible' : ''}">{@render children()}</span>
	<!-- the coin exists only while busy: an idle button carries no animated SVG; the dark disc keeps the gold readable on accent fills -->
	<span class="inline-flex items-center justify-center gap-2 whitespace-nowrap [grid-area:1/1] {busy ? '' : 'invisible'}" aria-hidden={!busy}>
		{#if busy}<span class="-ml-1 grid size-[26px] place-items-center rounded-full bg-[#12151b]"><Loader size="sm" /></span>{:else}<span class="-ml-1 inline-block size-[26px]"></span>{/if}{label}
	</span>
</span>
