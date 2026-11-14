<script lang="ts">
	import { BRAND } from '#lib/brand.ts';
	let { class: className = '' }: { class?: string } = $props();
	const id = $props.id();
	const LOGO =
		'M18.538 253.728 L139.237 49.216 L376.699 51.488 L493.462 258.272 L372.763 462.784 L135.301 460.512 Z M160.333 86.577 L61.442 254.138 L157.109 423.561 L351.667 425.423 L450.558 257.862 L354.891 88.439 Z M90.656 258.855 L173.377 115.579 L174.055 115.579 L337.424 115.579 L338.615 115.579 L369.411 168.92 L312.649 213.88 L297.255 187.217 L214.737 187.217 L173.377 258.855 L214.737 330.493 L297.458 330.493 L312.77 303.972 L369.411 349.143 L338.818 402.132 L173.377 402.132 Z M199.923 258.855 L227.741 210.673 L227.969 210.673 L282.907 210.673 L283.308 210.673 L293.664 228.611 L255.996 258.855 L274.616 274.027 L293.664 289.217 L283.376 307.037 L227.741 307.037 Z';
</script>

<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 512 512" role="img" aria-label={BRAND} class={className} fill="#c58b18">
	<defs>
		<clipPath id="{id}-c"><path d={LOGO} /></clipPath>
		<linearGradient id="{id}-g" x1="0" x2="1" y1="0" y2="0">
			<stop offset="0" stop-color="#fff" stop-opacity="0" /><stop offset=".5" stop-color="#fff" stop-opacity=".95" /><stop offset="1" stop-color="#fff" stop-opacity="0" />
		</linearGradient>
	</defs>
	<path d={LOGO} />
	<g clip-path="url(#{id}-c)">
		<rect class="glint" x="0" y="-40" width="140" height="592" fill="url(#{id}-g)" style="mix-blend-mode:soft-light" />
		<rect class="glint" x="0" y="-40" width="140" height="592" fill="url(#{id}-g)" opacity=".5" />
	</g>
</svg>

<style>
	/* Same shine as the Loader, but one pass per 7 s (~1.1 s of travel) so the header never looks like it is loading. */
	.glint { animation: sweep 7s cubic-bezier(0.45, 0, 0.3, 1) infinite; }
	@keyframes sweep {
		0% { transform: translateX(-300px) skewX(-22deg); }
		16%, 100% { transform: translateX(620px) skewX(-22deg); }
	}
	@media (prefers-reduced-motion: reduce) {
		.glint { display: none; }
	}
</style>
