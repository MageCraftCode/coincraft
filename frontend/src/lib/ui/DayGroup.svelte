<script lang="ts">
	import type { Snippet } from 'svelte';
	import { i18n } from '#lib/i18n.svelte.ts';
	import { formatMoney, unsigned } from '#lib/money.ts';

	let { label, total, currency, children }: { label: string; total: string; currency: string; children: Snippet } = $props();
</script>

<section>
	<h2 class="flex items-baseline justify-between px-4 pb-1.5 pt-5 text-sm text-muted"><span>{label}</span><span class="num font-semibold text-ink">{formatMoney(unsigned(total), currency, i18n.lang)}</span></h2>
	<ul class="mx-2 divide-y divide-line/60 overflow-hidden rounded-xl border border-line/60 bg-surface">{@render children()}</ul>
</section>
