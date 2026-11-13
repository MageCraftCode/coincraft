<script lang="ts">
	import { permille } from '#lib/entries.ts';

	let { tags, color, label, money, selected = null, onselect }: { tags: { id?: string | null; name: string; sum: string }[]; color: string; label: string; money: (amount: string) => string; selected?: string | null; onselect?: (id: string) => void } = $props();
	const cols = $derived(Math.max(2, Math.ceil(Math.sqrt(tags.length))));
	const rows = $derived(Math.max(1, Math.ceil(tags.length / cols)));
	const cell = $derived(Math.min(280 / cols, 150 / rows));
	const rowPitch = $derived(cell + 12);
	const viewHeight = $derived(40 + rows * rowPitch);
	const units = (amount: string) => {
		const [whole, decimal = ''] = amount.replace('-', '').split('.');
		return BigInt(whole + decimal.padEnd(4, '0').slice(0, 4));
	};
	const maxSum = $derived(tags.reduce((max, tag) => (units(tag.sum) > units(max) ? tag.sum : max), '0'));
	const bubble = (tag: { sum: string }, index: number) => {
		const rMax = cell * 0.47;
		const share = permille(tag.sum, maxSum) / 1000;
		return { x: 20 + ((index % cols) + 0.5) * (280 / cols), y: 20 + Math.floor(index / cols) * rowPitch + cell / 2, r: Math.max(8, rMax * Math.sqrt(share)) };
	};
	const shortName = (name: string, radius: number) => name.length > Math.floor(radius / 4) ? `${name.slice(0, Math.max(1, Math.floor(radius / 4) - 1))}…` : name;
	const labelName = (name: string) => {
		const chars = Math.max(1, Math.min(12, Math.floor((cell - 4) / 4.5)));
		return name.length > chars ? `${name.slice(0, Math.max(1, chars - 1))}…` : name;
	};
</script>

<svg viewBox={`0 0 320 ${viewHeight}`} class="mx-auto w-full max-w-md" role="img" aria-label={label}>
	{#each tags as tag, i (tag.id ?? 'none')}
		{@const b = bubble(tag, i)}
		{@const on = !!tag.id && tag.id === selected}
		<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
		<g class:cursor-pointer={!!tag.id && !!onselect} opacity={selected && !on ? '.5' : '1'} onclick={() => tag.id && onselect?.(tag.id)}>
			<circle cx={b.x} cy={b.y} r={b.r} fill={color} fill-opacity={on ? '.55' : '.3'} stroke={color} stroke-width={on ? 4 : 2}><title>{tag.name}</title></circle>
			{#if b.r >= 24}<text x={b.x} y={b.y + 4} text-anchor="middle" class="fill-current text-[11px]">{shortName(tag.name, b.r)}</text>
			{:else}<text x={b.x} y={b.y + b.r + 10} text-anchor="middle" class="fill-current text-[9px]">{labelName(tag.name)}</text>{/if}
		</g>
	{/each}
</svg>
<ul class="sr-only">
	{#each tags as tag (tag.id ?? 'none')}<li>{#if tag.id && onselect}<button type="button" aria-pressed={tag.id === selected} onclick={() => onselect(tag.id!)}>{tag.name}: {money(tag.sum)}</button>{:else}{tag.name}: {money(tag.sum)}{/if}</li>{/each}
</ul>
