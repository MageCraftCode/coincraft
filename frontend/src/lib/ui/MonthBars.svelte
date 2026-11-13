<script lang="ts">
	import { permille } from '#lib/entries.ts';
	import type { Lang } from '#lib/i18n.svelte.ts';
	import { formatMoney } from '#lib/money.ts';

	let { months, currency, lang, kind, label }: { months: { month: string; sum: string }[]; currency: string; lang: Lang; kind: 'expense' | 'income'; label: string } = $props();
	const units = (amount: string) => {
		const [whole, decimal = ''] = amount.split('.');
		return BigInt(whole + decimal.padEnd(4, '0').slice(0, 4));
	};
	const max = $derived(months.reduce((highest, month) => (units(month.sum) > units(highest) ? month.sum : highest), '0'));
	const name = (month: string) => new Intl.DateTimeFormat(lang === 'es' ? 'es-CR' : 'en-US', { month: 'short', timeZone: 'UTC' }).format(new Date(`${month}-01T00:00:00Z`)).replace('.', '');
</script>

<div data-testid="month-bars" class="flex h-44 items-end gap-2" role="list" aria-label={label}>
	{#each months as month, i (month.month)}
		<div data-testid="month-bar" role="listitem" aria-label={`${name(month.month)}: ${formatMoney(month.sum, currency, lang)}`} class="flex h-full min-w-0 flex-1 flex-col items-center justify-end gap-1">
			<span class="num max-w-full break-all text-center text-[10px] leading-tight text-muted">{formatMoney(month.sum, currency, lang)}</span>
			<div class="w-full rounded-t {i === months.length - 1 ? (kind === 'expense' ? 'bg-expf' : 'bg-incf') : (kind === 'expense' ? 'bg-expf/40' : 'bg-incf/40')}" style:height={`${Math.max(permille(month.sum, max) / 10, month.sum === '0.00' ? 0 : 2)}%`}></div>
			<span class="text-xs {i === months.length - 1 ? 'font-semibold' : 'text-muted'}">{name(month.month)}</span>
		</div>
	{/each}
</div>
