<script lang="ts">
	import type { Snippet } from 'svelte';
	import { X } from '@lucide/svelte';
	import { t } from '#lib/i18n.svelte.ts';

	// Small modal of the installment flows: title, body, stacked actions.
	let { title, error = '', wide = false, onclose, children, actions }: { title: string; error?: string; wide?: boolean; onclose: () => void; children: Snippet; actions: Snippet } = $props();
	let dialog: HTMLDialogElement;
	const id = `plan-dialog-${Math.random().toString(36).slice(2, 8)}`;
	$effect(() => dialog.showModal());
	// The bar sticks at -bottom-5: Chrome measures sticky insets from the padding-box minus the dialog's p-5, so bottom-0 pushed it 20px up over the last lines.
</script>

<dialog bind:this={dialog} aria-labelledby={id} onclose={onclose} onclick={(e) => e.target === dialog && dialog.close()} class="m-auto max-h-[calc(100dvh-2rem)] w-[calc(100%-2rem)] {wide ? 'max-w-lg' : 'max-w-md'} overflow-y-auto rounded-xl border border-line bg-surface p-5 text-ink shadow-2xl backdrop:bg-scrim">
	<div class="flex items-start justify-between gap-3">
		<h3 {id} class="text-lg font-semibold">{title}</h3>
		<button type="button" class="-mr-2 -mt-2 grid size-11 place-items-center text-muted" aria-label={t('entry.close')} onclick={() => dialog.close()}><X class="size-5" aria-hidden="true" /></button>
	</div>
	<div class="mt-3 space-y-4 pb-3">
		{@render children()}
		{#if error}<p role="alert" class="text-sm text-exp">{error}</p>{/if}
	</div>
	<div data-testid="plan-actions" class="sticky -bottom-5 -mx-5 -mb-5 flex flex-col-reverse gap-2 bg-surface px-5 pb-5 pt-5 sm:flex-row sm:justify-end">
		<button type="button" class="inline-flex min-h-11 items-center justify-center gap-2 rounded-lg border border-line px-4 text-sm font-semibold" onclick={() => dialog.close()}>{t('common.cancel')}</button>
		{@render actions()}
	</div>
</dialog>
