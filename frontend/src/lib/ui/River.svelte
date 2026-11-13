<script lang="ts">
	import { i18n, t } from '#lib/i18n.svelte.ts';
	import { difference, formatMoney } from '#lib/money.ts';

	let { incomes, expenses, currency }: { incomes: string; expenses: string; currency: string } = $props();

	// Ported from a prototype's river(): income enters on top and forks into expenses (left) and saved (down); the overspent gap joins from the right.
	const d = $derived(difference(incomes, [expenses]));
	const over = $derived(d.startsWith('-'));
	const rest = $derived(over ? d.slice(1) : d);
	const money = (v: string) => formatMoney(v, currency, i18n.lang);
	const geo = $derived.by(() => {
		// Number() only sizes SVG bands; nothing shown, summed or saved comes from it.
		const [inc, exp, saved, gap] = [incomes, expenses, over ? '0' : rest, over ? rest : '0'].map(Number);
		const S = 110 / (Math.max(inc, exp) || 1);
		const [wi, we, ws, wg] = [inc, exp, saved, gap].map((v) => v * S);
		const left = 170 - wi / 2;
		const xi = left + wi / 2,
			xe = left + we / 2,
			xs = left + wi - ws / 2,
			xg = left + wi + wg / 2;
		// Overspent: income turns red first, then the gap joins red-to-red below it, never out of the green.
		const yFork = gap ? 210 : 150,
			yTurn = yFork + 70,
			R = we / 2 + 28,
			yLow = yTurn + R,
			Rg = wg / 2 + 24,
			yIn = yFork - Rg;
		const H = Math.max(saved ? 380 : 0, yLow + we / 2 + 50);
		return { wi, we, ws, wg, xi, xe, xs, xg, yFork, yTurn, R, yLow, Rg, yIn, H, g: gap ? [110, yFork - 10] : [yFork, yTurn + 20] };
	});
	const aria = $derived(t('resumen.river_label', { inc: money(incomes), exp: money(over ? incomes : expenses), rest: over ? t('resumen.river_gap', { amount: money(rest) }) : t('resumen.river_saved', { amount: money(rest) }) }));
</script>

{#snippet band(d: string, w: number, stroke: string, mask?: string)}
	{#if w > 0.5}<path {d} fill="none" {stroke} stroke-width={w} mask={mask && `url(#${mask})`} />{/if}
{/snippet}

<svg viewBox="0 0 400 {geo.H}" class="mx-auto block w-full max-w-md" role="img" aria-label={aria}>
	<defs>
		<linearGradient id="rv-g" gradientUnits="userSpaceOnUse" x1="0" y1={geo.g[0]} x2="0" y2={geo.g[1]}><stop offset="0" stop-color="var(--inc-f)" /><stop offset="1" stop-color="var(--exp-f)" /></linearGradient>
		<linearGradient id="rv-fh" gradientUnits="userSpaceOnUse" x1="0" y1="0" x2="400" y2="0"><stop offset="0" stop-color="#000" /><stop offset=".2" stop-color="#fff" /><stop offset=".8" stop-color="#fff" /><stop offset="1" stop-color="#000" /></linearGradient>
		<linearGradient id="rv-fv" gradientUnits="userSpaceOnUse" x1="0" y1="270" x2="0" y2="355"><stop offset="0" stop-color="#fff" /><stop offset="1" stop-color="#000" /></linearGradient>
		<mask id="rv-mh" maskUnits="userSpaceOnUse" x="0" y="0" width="400" height={geo.H}><rect width="400" height={geo.H} fill="url(#rv-fh)" /></mask>
		<mask id="rv-mv" maskUnits="userSpaceOnUse" x="0" y="0" width="400" height={geo.H}><rect width="400" height={geo.H} fill="url(#rv-fv)" /></mask>
	</defs>
	{@render band(`M${geo.xi} 54 V${geo.yFork + 2}`, geo.wi, over ? 'url(#rv-g)' : 'var(--inc-f)')}
	{@render band(`M400 ${geo.yIn} H${geo.xg + geo.Rg} A${geo.Rg} ${geo.Rg} 0 0 0 ${geo.xg} ${geo.yFork} V${geo.yFork + 2}`, geo.wg, 'var(--exp-f)', 'rv-mh')}
	{@render band(`M${geo.xe} ${geo.yFork} V${geo.yTurn} A${geo.R} ${geo.R} 0 0 1 ${geo.xe - geo.R} ${geo.yLow} H0`, geo.we, over ? 'var(--exp-f)' : 'url(#rv-g)', 'rv-mh')}
	{@render band(`M${geo.xs} ${geo.yFork} V355`, geo.ws, 'var(--inc-f)', 'rv-mv')}
	<text x={geo.xi} y="22" text-anchor="middle" class="fill-muted text-[13px]">{t('resumen.income')}</text>
	<text x={geo.xi} y="42" text-anchor="middle" class="num fill-ink text-[17px] font-semibold">{money(incomes)}</text>
	<text x="8" y={geo.yLow + geo.we / 2 + 20} class="fill-muted text-[13px]">{t('resumen.expenses')}</text>
	<text x="8" y={geo.yLow + geo.we / 2 + 40} class="num fill-exp text-[17px] font-semibold">{money(expenses)}</text>
	{#if !over && geo.ws > 0.5}
		<text x={geo.xs + geo.ws / 2 + 10} y="330" class="fill-muted text-[13px]">{t('resumen.saved')}</text>
		<text x={geo.xs + geo.ws / 2 + 10} y="350" class="num fill-inc text-[17px] font-semibold">{money(rest)}</text>
	{/if}
	{#if over}
		<text x="396" y={geo.yIn - geo.wg / 2 - 30} text-anchor="end" class="fill-muted text-[13px]">{t('resumen.from_balance')}</text>
		<text x="396" y={geo.yIn - geo.wg / 2 - 10} text-anchor="end" class="num fill-exp text-[17px] font-semibold">{money(rest)}</text>
	{/if}
</svg>
