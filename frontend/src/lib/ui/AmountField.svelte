<script lang="ts">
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
		onfocus
	}: { label: string; value: string; currency: string; line: string; tone: string; small?: boolean; caret?: boolean; invalid: boolean; readonly: boolean; inputmode: 'decimal' | 'none'; maxlength: number; onfocus?: () => void } = $props();
	const display = $derived(keypadParts(value, i18n.lang));
	// The caret is invisible and the input is wider than the number: a click must never leave typing in front of it.
	const toEnd = (e: Event) => {
		const input = e.currentTarget as HTMLInputElement;
		input.setSelectionRange(input.value.length, input.value.length);
	};
</script>

<div data-testid="amount-row" class="flex items-end justify-between gap-3 {line}">
	<span class="relative flex min-w-0 flex-1 items-end self-stretch">
		<!-- The input holds the raw keypad buffer; the span after it is its formatted face.
		     It covers from the panel edge (its padding: 1rem, 1.25rem on desktop) to 5 px before the pill, over the whole row. -->
		<input aria-label={label} aria-invalid={invalid} {inputmode} autocomplete="off" {maxlength} {readonly} {onfocus} onclick={toEnd} class="peer num absolute -left-4 top-0 w-[calc(100%+1rem+7px)] min-w-0 bg-transparent text-transparent caret-transparent !outline-none lg:-left-5 lg:w-[calc(100%+1.25rem+7px)] {small ? 'h-[calc(100%+0.375rem)]' : 'h-[calc(100%+0.5rem)]'}" bind:value />
		<span class="flex min-w-0 items-baseline gap-2 font-semibold peer-focus:rounded peer-focus:outline peer-focus:outline-2 peer-focus:outline-acct {small ? 'text-3xl' : 'text-4xl'} {tone}">
			<span class="num" aria-hidden="true">{currencySymbol(currency)}</span>
			<span class="num truncate" aria-hidden="true">{display.int}{#if display.sep}<span class="{small ? 'text-xl' : 'text-2xl'} {value.includes(',') || value.includes('.') ? '' : 'opacity-50'}">{display.sep}{display.dec}</span>{/if}</span>
			{#if caret}<span class="h-8 w-0.5 self-center bg-acct" aria-hidden="true"></span>{/if}
		</span>
	</span>
	<span data-testid="amount-currency" class="inline-flex min-h-10 items-center rounded-lg bg-surface2 px-3 text-sm font-semibold">{currency}</span>
</div>
