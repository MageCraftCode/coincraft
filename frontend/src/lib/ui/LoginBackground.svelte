<svg class="background" aria-hidden="true" viewBox="0 0 1440 900" preserveAspectRatio="xMidYMid slice">
	<defs>
		<pattern id="login-hex" width="150" height="130" patternUnits="userSpaceOnUse">
			<path class="hex-pattern" d="M37 0l38 22v44l-38 22L0 66V22zM112 0l38 22v44l-38 22-37-22V22zM0 66l37 22v42l-37 22" />
		</pattern>
		<filter id="login-glow" x="-20%" y="-20%" width="140%" height="140%">
			<feGaussianBlur stdDeviation="3" result="blur" />
			<feMerge><feMergeNode in="blur" /><feMergeNode in="SourceGraphic" /></feMerge>
		</filter>
	</defs>
	<rect width="1440" height="900" fill="url(#login-hex)" class="hex" />
	<g class="nodes">
		<path d="M110 180L360 310 570 190 780 330 1030 185 1320 340M70 690L330 530 600 680 850 520 1120 670 1370 510" />
		<circle cx="360" cy="310" r="6" /><circle class="mobile-shift" cx="780" cy="330" r="6" /><circle cx="1030" cy="185" r="6" />
		<circle cx="600" cy="680" r="6" /><circle cx="1120" cy="670" r="6" />
	</g>
	<g class="flow" filter="url(#login-glow)">
		<path d="M-40 720C220 520 240 820 500 600S800 150 1040 350s260 20 450-190" />
		<path d="M-40 240C190 50 390 300 590 180s360 210 570 40 230-70 330 70" />
		<path d="M0 470C260 390 390 550 620 400s460 180 820 30" />
		<path d="M-20 110C250 250 400 20 660 160s390 310 800 130" />
	</g>
</svg>

<style>
	.background { position: fixed; inset: 0; z-index: 0; width: 100%; height: 100%; pointer-events: none; }
	.hex-pattern, .nodes path { fill: none; stroke: #875d0d; opacity: .42; }
	.nodes circle { fill: #875d0d; opacity: .9; }
	.flow path { fill: none; stroke: #875d0d; stroke-width: 2.5; opacity: .78; }
	:global(.dark) .hex-pattern, :global(.dark) .nodes path { stroke: #c58b18; }
	:global(.dark) .nodes circle { fill: #c58b18; }
	:global(.dark) .flow path { stroke: #c58b18; }
	@media (max-width: 767px) { .nodes .mobile-shift { transform: translateY(260px); } }
	@media (prefers-reduced-motion: reduce) { .background { animation: none; } }
</style>
