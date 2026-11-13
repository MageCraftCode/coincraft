<script lang="ts">
	import { permille } from '#lib/entries.ts';

	let { slices, total, label, children }: { slices: { sum: string; color: string }[]; total: string; label: string; children?: import('svelte').Snippet } = $props();
	const R = 80,
		C = 2 * Math.PI * R;
	// SVG geometry only: stroke lengths come from exact per-mille shares, never from the amount strings.
	const arcs = $derived(
		slices.reduce<{ color: string; len: number; off: number }[]>((acc, s) => {
			const len = (C * permille(s.sum, total)) / 1000;
			return [...acc, { color: s.color, len, off: acc.length ? acc[acc.length - 1].off + acc[acc.length - 1].len : 0 }];
		}, [])
	);
</script>

<div class="relative size-56 shrink-0">
	<svg viewBox="0 0 200 200" role="img" aria-label={label}>
		{#each arcs as a, i (i)}
			<circle r={R} cx="100" cy="100" fill="none" stroke={a.color} stroke-width="26" stroke-dasharray="{Math.max(a.len - 2, 0)} {C - a.len + 2}" stroke-dashoffset={-a.off} transform="rotate(-90 100 100)" />
		{/each}
	</svg>
	<div class="absolute inset-0 grid place-items-center text-center">{@render children?.()}</div>
</div>
