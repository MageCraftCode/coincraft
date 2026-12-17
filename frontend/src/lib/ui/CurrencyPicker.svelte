<script lang="ts">
	import { Check, X } from '@lucide/svelte';
	import { i18n, t } from '#lib/i18n.svelte.ts';
	import { currencySymbol } from '#lib/money.ts';

	// Bottom sheet on a phone, centred dialog on desktop. Few currencies, so a radiogroup and no search.
	let { account, value, options, onpick, onclose }: { account: string; value: string; options: string[]; onpick: (currency: string) => void; onclose: () => void } = $props();
	let dialog: HTMLDialogElement;
	const names = $derived(new Intl.DisplayNames(i18n.lang === 'es' ? 'es-CR' : 'en-US', { type: 'currency' }));
	const hasRate = (c: string) => c === 'CRC' || account === 'CRC';
	const note = (c: string) => (c === account ? t('cur.opt_account') : hasRate(c) ? t('cur.opt_convert', { account }) : t('cur.opt_nopair', { account }));
	$effect(() => dialog.showModal());
</script>

<dialog bind:this={dialog} aria-labelledby="cur-title" onclose={onclose} onclick={(e) => e.target === dialog && dialog.close()} class="m-0 mt-auto w-full max-w-none rounded-t-2xl border border-line bg-surface p-5 text-ink shadow-2xl backdrop:bg-scrim lg:m-auto lg:max-w-md lg:rounded-2xl">
	<div class="flex items-start justify-between gap-3">
		<h3 id="cur-title" class="text-lg font-semibold">{t('cur.title')}</h3>
		<button type="button" class="-mr-2 -mt-2 grid size-11 place-items-center text-muted" aria-label={t('entry.close')} onclick={() => dialog.close()}><X class="size-5" aria-hidden="true" /></button>
	</div>
	<p class="mt-1 text-sm text-muted">{t('cur.intro', { account })}</p>
	<div role="radiogroup" aria-label={t('cur.title')} class="mt-3 space-y-2">
		{#each options as c (c)}
			<button type="button" role="radio" aria-checked={c === value} class="flex min-h-14 w-full items-center gap-3 rounded-xl px-3 py-2 text-left focus-visible:ring-2 focus-visible:ring-acc {c === value ? 'bg-surface2 ring-2 ring-acc' : ''}" onclick={() => { onpick(c); dialog.close(); }}>
				<span class="grid size-10 shrink-0 place-items-center rounded-full bg-surface2 font-semibold" aria-hidden="true">{currencySymbol(c)}</span>
				<span class="min-w-0 flex-1"><span class="block"><b>{c}</b> · {names.of(c)}</span><span class="block text-sm text-muted">{note(c)}</span></span>
				{#if c === value}<Check class="size-5 text-acct" aria-hidden="true" />{/if}
			</button>
		{/each}
	</div>
	<p class="mt-3 text-sm text-muted">{t('cur.footer')}</p>
</dialog>
