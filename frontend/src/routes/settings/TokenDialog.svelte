<script lang="ts">
	import type { Component, Snippet } from 'svelte';

	// Modal shell of the token dialogs. Esc and a backdrop click ask `onrequestclose`, so a caller can confirm first.
	let { title, icon: Icon, tone, onrequestclose, children, actions }: { title: string; icon: Component<{ class?: string; 'aria-hidden'?: 'true' }>; tone: string; onrequestclose: () => void; children: Snippet; actions: Snippet } = $props();
	let dialog: HTMLDialogElement;
	const id = $props.id();
	$effect(() => {
		const back = document.activeElement;
		dialog.showModal();
		return () => back instanceof HTMLElement && back.focus();
	});
</script>

<dialog bind:this={dialog} aria-labelledby={id} oncancel={(e) => (e.preventDefault(), onrequestclose())} onclose={() => (dialog.showModal(), onrequestclose())} onclick={(e) => e.target === dialog && onrequestclose()} class="m-auto max-h-[calc(100dvh-2rem)] w-[calc(100%-2rem)] max-w-xl overflow-y-auto rounded-xl border border-line bg-surface p-0 text-ink shadow-2xl backdrop:bg-scrim">
	<div class="p-5">
	<div class="flex items-center gap-3">
		<span class="grid size-10 shrink-0 place-items-center rounded-full {tone}"><Icon class="size-5" aria-hidden="true" /></span>
		<h3 {id} class="text-lg font-semibold">{title}</h3>
	</div>
	<div class="mt-4 space-y-4">{@render children()}</div>
	<div class="flex flex-col-reverse gap-2 pt-5 sm:flex-row sm:justify-end">{@render actions()}</div>
	</div>
</dialog>
