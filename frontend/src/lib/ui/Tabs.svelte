<script lang="ts">
	import type { Component } from 'svelte';
	// `side`: from lg up the tabs stack vertically (settings); the optional icon is shown in that layout only.
	let { items, selected, onselect, label, side = false }: { items: [key: string, label: string, icon?: Component][]; selected: string; onselect: (key: string) => void; label?: string; side?: boolean } = $props();

	// Roving tabindex: arrows/Home/End move focus and selection together (WAI-ARIA tabs, automatic activation).
	function onkeydown(e: KeyboardEvent, i: number) {
		const n = items.length;
		const j = { ArrowRight: (i + 1) % n, ArrowDown: (i + 1) % n, ArrowLeft: (i - 1 + n) % n, ArrowUp: (i - 1 + n) % n, Home: 0, End: n - 1 }[e.key];
		if (j === undefined) return;
		e.preventDefault();
		onselect(items[j][0]);
		document.getElementById(`tab-${items[j][0]}`)?.focus();
	}
	// On a phone the strip scrolls sideways: keep the active tab in view (e.g. after a ?tab= deep link).
	// Widths change once the web font and layout settle, so scroll again after that, centred.
	$effect(() => {
		void items.length;
		const go = () => document.getElementById(`tab-${selected}`)?.scrollIntoView({ block: 'nearest', inline: side ? 'nearest' : 'center' });
		go();
		requestAnimationFrame(go);
		void document.fonts?.ready.then(go);
	});
</script>

<div role="tablist" aria-label={label} aria-orientation={side ? 'vertical' : undefined} class="flex overflow-x-auto border-b border-line {side ? 'gap-1 lg:flex-col lg:overflow-visible lg:border-0' : ''}">
	{#each items as [key, text, Icon], i (key)}
		<button
			role="tab"
			type="button"
			id="tab-{key}"
			aria-controls="panel-{key}"
			aria-selected={selected === key}
			tabindex={selected === key ? 0 : -1}
			class={side
				? `flex min-h-11 flex-none items-center gap-2.5 whitespace-nowrap rounded-lg px-3 text-sm lg:text-left ${selected === key ? 'bg-surface2 font-semibold text-ink' : 'text-muted'}`
				: `min-h-11 flex-1 whitespace-nowrap px-3 py-3 text-center text-xs font-semibold uppercase tracking-wide sm:text-sm ${selected === key ? 'border-b-2 border-acc text-ink' : 'text-muted'}`}
			onclick={() => onselect(key)}
			onkeydown={(e) => onkeydown(e, i)}>{#if side && Icon}<Icon class="size-4 shrink-0" aria-hidden="true" />{/if}{text}</button
		>
	{/each}
</div>
