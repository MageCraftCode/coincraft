<script lang="ts">
	// CoinCraft loading indicator: the gold logo with a CSS-only diagonal shine.
	// sm = bare 20 px coin (inside a button), md = 56 px block, lg = 96 px centred section/page loader.
	let { size = 'md', label = '', sub = '', class: className = '' }: { size?: 'sm' | 'md' | 'lg'; label?: string; sub?: string; class?: string } = $props();
	const id = $props.id();
	const LOGO =
		'M18.538 253.728 L139.237 49.216 L376.699 51.488 L493.462 258.272 L372.763 462.784 L135.301 460.512 Z M160.333 86.577 L61.442 254.138 L157.109 423.561 L351.667 425.423 L450.558 257.862 L354.891 88.439 Z M90.656 258.855 L173.377 115.579 L174.055 115.579 L337.424 115.579 L338.615 115.579 L369.411 168.92 L312.649 213.88 L297.255 187.217 L214.737 187.217 L173.377 258.855 L214.737 330.493 L297.458 330.493 L312.77 303.972 L369.411 349.143 L338.818 402.132 L173.377 402.132 Z M199.923 258.855 L227.741 210.673 L227.969 210.673 L282.907 210.673 L283.308 210.673 L293.664 228.611 L255.996 258.855 L274.616 274.027 L293.664 289.217 L283.376 307.037 L227.741 307.037 Z';
</script>

{#snippet coin()}
	<svg class="coin {size}" viewBox="0 0 512 512" aria-hidden="true" focusable="false">
		<defs>
			<clipPath id="{id}-c"><path d={LOGO} /></clipPath>
			<linearGradient id="{id}-g" x1="0" x2="1" y1="0" y2="0">
				<stop offset="0" stop-color="#fff" stop-opacity="0" /><stop offset=".5" stop-color="#fff" stop-opacity=".95" /><stop offset="1" stop-color="#fff" stop-opacity="0" />
			</linearGradient>
		</defs>
		<path class="base" d={LOGO} />
		<g clip-path="url(#{id}-c)">
			<rect class="glint" x="0" y="-40" width="140" height="592" fill="url(#{id}-g)" style="mix-blend-mode:soft-light" />
			<rect class="glint" x="0" y="-40" width="140" height="592" fill="url(#{id}-g)" opacity=".5" />
		</g>
	</svg>
{/snippet}

{#if size === 'sm'}
	{@render coin()}
{:else if size === 'lg'}
	<!-- section loader: dimmed skeleton of the content with the coin over it -->
	<div class="stage {className}">
		<div class="skel" aria-hidden="true"><i></i><i></i><i></i><i></i><i></i></div>
		<div role="status" aria-live="polite" class="ovl">
			{@render coin()}
			{#if label}<div><p class="st">{label}</p>{#if sub}<p class="sub">{sub}</p>{/if}</div>{/if}
		</div>
	</div>
{:else}
	<div role="status" aria-live="polite" class="blk {size} {className}">
		{@render coin()}
		{#if label}
			<div class="txt">
				<p class="st">{label}</p>
				{#if sub}<p class="sub">{sub}</p>{/if}
			</div>
		{/if}
	</div>
{/if}

<style>
	.coin { --s: 56px; width: var(--s); height: var(--s); display: block; flex: none; }
	.coin.sm { --s: 20px; }
	.coin.lg { --s: 96px; }
	.base { fill: var(--coin); }
	.glint { animation: sweep 1.6s cubic-bezier(0.45, 0, 0.3, 1) infinite; }
	/* the shine crosses the 512 box in ~70 % of the loop, then rests so it reads as a glint, not a strobe */
	@keyframes sweep {
		0% { transform: translateX(-300px) skewX(-22deg); }
		70%, 100% { transform: translateX(620px) skewX(-22deg); }
	}
	@keyframes pulse { 0%, 100% { opacity: 1; } 50% { opacity: 0.55; } }
	@media (prefers-reduced-motion: reduce) {
		.glint { display: none; }
		.coin { animation: pulse 2s ease-in-out infinite; }
	}
	.blk { display: flex; align-items: center; gap: 16px; }
	.stage { position: relative; min-height: 300px; border: 1px solid var(--line); border-radius: 14px; overflow: hidden; background: var(--surface); }
	.skel { padding: 16px; display: grid; gap: 10px; }
	.skel i { display: block; height: 14px; border-radius: 6px; background: var(--surface2); }
	.skel i:nth-child(1) { width: 55%; height: 26px; }
	.skel i:nth-child(3) { width: 80%; }
	.skel i:nth-child(5) { width: 65%; }
	.ovl { position: absolute; inset: 0; display: grid; place-content: center; justify-items: center; gap: 14px; background: color-mix(in srgb, var(--bg) 72%, transparent); backdrop-filter: blur(2px); text-align: center; padding: 16px; }
	.txt { min-width: 0; }
	.st { margin: 0; font-size: 15px; font-weight: 600; }
	.lg .st { font-size: 16px; }
	.sub { margin: 2px 0 0; font-size: 13px; color: var(--muted); }
</style>
