<script lang="ts">
	import { LocateFixed } from '@lucide/svelte';
	import L from 'leaflet';
	import 'leaflet/dist/leaflet.css';
	import 'leaflet.markercluster';
	import 'leaflet.markercluster/dist/MarkerCluster.css';
	import 'leaflet.markercluster/dist/MarkerCluster.Default.css';
	import { flushSync, mount, onMount, unmount } from 'svelte';
	import type { Schemas } from '#lib/api.ts';
	import { iconFor } from '#lib/categoryIcons.ts';
	import { t } from '#lib/i18n.svelte.ts';
	import { categoryColor } from '#lib/palette.ts';

	let { entries, categories, selectedId = null, selectionVersion = 0, onselect, onvisible }: { entries: Schemas['LocationEntry'][]; categories: Schemas['CategoryOut'][]; selectedId?: string | null; selectionVersion?: number; onselect: (id: string) => void; onvisible: (ids: string[]) => void } = $props();
	let element = $state<HTMLDivElement>();
	let map: L.Map | undefined;
	let cluster: L.MarkerClusterGroup | undefined;
	let markers = new Map<string, L.Marker>();
	let lastMarkers = '';
	let fitted = false;
	let locationError = $state('');

	const category = (entry: Schemas['LocationEntry']) => entry.category ? categories.find((item) => item.id === entry.category?.id) : undefined;
	const color = (entry: Schemas['LocationEntry']) => {
		return categoryColor(category(entry)?.color);
	};
	const title = (entry: Schemas['LocationEntry']) => entry.category?.name ?? t('entries.no_category');
	const visible = () => map && onvisible(entries.filter((entry) => map!.getBounds().contains([entry.latitude, entry.longitude])).map((entry) => entry.id));
	function icon(entry: Schemas['LocationEntry']) {
		const target = document.createElement('span');
		const mounted = mount(iconFor(category(entry)?.icon), { target, props: { class: 'size-4', 'aria-hidden': true } });
		flushSync();
		const html = target.innerHTML;
		unmount(mounted);
		return html;
	}

	function updateMarkers() {
		if (!map || !cluster) return;
		cluster.clearLayers();
		markers = new Map();
		for (const entry of entries) {
			const marker = L.marker([entry.latitude, entry.longitude], { title: title(entry), icon: L.divIcon({ className: 'cc-pin', html: `<span style="background:${color(entry)}">${icon(entry)}</span>`, iconSize: [36, 36], iconAnchor: [18, 18] }) });
			const popup = document.createElement('div');
			popup.textContent = title(entry);
			marker.bindPopup(popup);
			marker.on('click', () => onselect(entry.id));
			markers.set(entry.id, marker);
			cluster.addLayer(marker);
		}
		if (entries.length && !fitted) {
			map.fitBounds(L.latLngBounds(entries.map((entry) => [entry.latitude, entry.longitude] as L.LatLngTuple)), { padding: [32, 32], maxZoom: 14 });
			fitted = true;
		}
		visible();
	}
	function locate() {
		navigator.geolocation?.getCurrentPosition(({ coords }) => map?.setView([coords.latitude, coords.longitude], 14), () => (locationError = t('locations.location_unavailable')));
	}

	onMount(() => {
		map = L.map(element!, { zoomControl: true }).setView([9.935, -84.091], 12);
		// Test-only hook lets e2e move the real Leaflet map.
		(map.getContainer() as HTMLElement & { __map?: L.Map }).__map = map;
		L.tileLayer('https://tile.openstreetmap.org/{z}/{x}/{y}.png', { attribution: '© OpenStreetMap contributors' }).addTo(map);
		cluster = L.markerClusterGroup();
		cluster.addTo(map);
		map.on('moveend', visible);
		return () => map?.remove();
	});
	$effect(() => {
		const key = JSON.stringify([entries.map((entry) => [entry.id, entry.latitude, entry.longitude, entry.category?.id]), categories.map((category) => [category.id, category.color, category.icon])]);
		if (key !== lastMarkers) {
			lastMarkers = key;
			updateMarkers();
		}
	});
	$effect(() => {
		selectionVersion;
		if (!selectedId || !map) return;
		const marker = markers.get(selectedId);
		if (marker) {
			map.setView(marker.getLatLng(), Math.max(map.getZoom(), 14));
			marker.openPopup();
		}
	});
</script>

<div class="relative h-full min-h-72 overflow-hidden" data-testid="locations-map">
	<div bind:this={element} class="h-full min-h-72" aria-label={t('locations.map')}></div>
	<button type="button" class="absolute right-3 top-16 z-[500] grid size-11 place-items-center rounded-lg border border-line bg-surface text-muted shadow" aria-label={t('locations.my_location')} onclick={locate}><LocateFixed class="size-5" aria-hidden="true" /></button>
	{#if locationError}<p role="status" class="absolute bottom-3 left-3 z-[500] rounded bg-surface px-2 py-1 text-xs text-muted shadow">{locationError}</p>{/if}
</div>

<style>
	:global(.cc-pin) { background: transparent; border: 0; }
	:global(.cc-pin span) { display: grid; width: 36px; height: 36px; place-items: center; border: 2px solid white; border-radius: 9999px; color: white; box-shadow: 0 2px 5px rgb(0 0 0 / .35); }
	:global(.leaflet-bar) { border: 1px solid var(--line); border-radius: .5rem; box-shadow: 0 2px 5px rgb(0 0 0 / .25); }
	:global(.leaflet-bar a) { border-bottom-color: var(--line); background: var(--surface); color: var(--text); }
	:global(.leaflet-bar a:hover) { background: var(--surface2); color: var(--text); }
	:global(.marker-cluster), :global(.marker-cluster div) { display: grid; place-items: center; background: var(--acc); color: white; }
	:global(.marker-cluster) { border: 2px solid white; border-radius: 9999px; }
	:global(.marker-cluster div) { width: 100%; height: 100%; margin: 0; border-radius: inherit; }
</style>
