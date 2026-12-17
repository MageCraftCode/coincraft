<script lang="ts">
	import { ChevronDown, Lock } from '@lucide/svelte';
	import { i18n } from '#lib/i18n.svelte.ts';
	import { currencySymbol, keypadParts } from '#lib/money.ts';

	let {
		label,
		value = $bindable(),
		currency,
		line,
		tone,
		small = false,
		caret = false,
		invalid,
		readonly,
		inputmode,
		maxlength,
		onfocus,
		pill
	}: { label: string; value: string; currency: string; line: string; tone: string; small?: boolean; caret?: boolean; invalid: boolean; readonly: boolean; inputmode: 'decimal' | 'none'; maxlength: number; onfocus?: () => void; pill?: { label: string; onclick: () => void; locked: boolean; why?: string } } = $props();
	const display = $derived(keypadParts(value, i18n.lang));
	// Text width in em at 0.66 em per digit (the widest common system fonts), group separators at half, decimals at two thirds of the size; the gap and caret are subtracted below as 1.25rem.
	const em = $derived.by(() => {
		const digits = display.int.replace(/\D/g, '').length;
		return (currencySymbol(currency).length * 1.05 + (digits + (display.int.length - digits) * 0.5 + display.sep.length * 0.5 + display.dec.length * 0.667) * 0.66).toFixed(2);
	});
	// The caret is invisible and the input is wider than the number: a click must never leave typing in front of it.
	const toEnd = (e: Event) => {
		const input = e.currentTarget as HTMLInputElement;
		input.setSelectionRange(input.value.length, input.value.length);
	};
</script>

<div data-testid="amount-row" class="flex items-end justify-between gap-3 {line}">
	<span class="relative flex min-w-0 flex-1 items-end self-stretch [container-type:inline-size]">
		<!-- The input holds the raw keypad buffer; the span after it is its formatted face.
		     It covers from the panel edge (its padding: 1rem, 1.25rem on desktop) to 5 px before the pill, over the whole row. -->
		<input aria-label={label} aria-invalid={invalid} {inputmode} autocomplete="off" {maxlength} {readonly} {onfocus} onclick={toEnd} class="peer num absolute -left-4 top-0 w-[calc(100%+1rem+7px)] min-w-0 bg-transparent text-transparent caret-transparent !outline-none lg:-left-5 lg:w-[calc(100%+1.25rem+7px)] {small ? 'h-[calc(100%+0.375rem)]' : 'h-[calc(100%+0.5rem)]'}" bind:value />
		<!-- Full size when it fits, else 100cqw / (the text width in em) down to 1rem; the line height is the full size's (40/36 px), as a minimum height, so the row never jumps; only an input too long for the 1rem floor wraps and grows it. -->
		<span style="--em:{em}" class="flex min-w-0 items-center gap-2 font-semibold peer-focus:rounded peer-focus:outline peer-focus:outline-2 peer-focus:outline-acct {small ? 'text-[clamp(1rem,calc((100cqw-1.25rem)/var(--em)),1.875rem)] leading-[1.2] min-h-9' : 'text-[clamp(1rem,calc((100cqw-1.25rem)/var(--em)),2.25rem)] leading-[1.111] min-h-10'} {tone}">
			<!-- The symbol and the digits share a baseline; the row centres that pair, so a shrunk amount sits mid-row. -->
			<span class="flex min-w-0 items-baseline gap-2">
				<span class="num" aria-hidden="true">{currencySymbol(currency)}</span>
				<span class="num min-w-0 [overflow-wrap:anywhere]" aria-hidden="true">{display.int}{#if display.sep}<span class="text-[0.667em] {value.includes(',') || value.includes('.') ? '' : 'opacity-50'}">{display.sep}{display.dec}</span>{/if}</span>
			</span>
			{#if caret}<span class="h-8 w-0.5 self-center bg-acct" aria-hidden="true"></span>{/if}
		</span>
	</span>
	{#if pill}
		<!-- A locked pill stays focusable and says why (aria-describedby), as a disabled control would hide the reason. -->
		<button type="button" data-testid="amount-currency" aria-label={pill.label} aria-haspopup={pill.locked ? undefined : 'dialog'} aria-disabled={pill.locked} aria-describedby={pill.why} onclick={() => !pill.locked && pill.onclick()} class="-my-0.5 inline-flex min-h-11 shrink-0 items-center rounded-lg bg-surface2 px-1.5 text-sm font-semibold focus-visible:ring-2 focus-visible:ring-acc {pill.locked ? 'text-muted' : ''}">{currency}{#if pill.locked}<Lock class="size-3" aria-hidden="true" />{:else}<ChevronDown class="size-3 text-muted" aria-hidden="true" />{/if}</button>
	{:else}
		<span data-testid="amount-currency" class="inline-flex min-h-10 items-center rounded-lg bg-surface2 px-3 text-sm font-semibold">{currency}</span>
	{/if}
</div>
