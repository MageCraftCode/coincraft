<script lang="ts">
	import Loader from '#lib/ui/Loader.svelte';
	import { Info } from '@lucide/svelte';
	import { client, codeOf, ok, type Schemas } from '#lib/api.ts';
	import { errorText, t } from '#lib/i18n.svelte.ts';
	import { excludeQuery, period, plannedQuery } from '#lib/period.svelte.ts';
	import Shell from '#lib/ui/Shell.svelte';
	import LocationRow from './LocationRow.svelte';
	import LocationMap from './Map.svelte';

	let entries = $state<Schemas['LocationEntry'][]>([]), categories = $state<Schemas['CategoryOut'][]>([]), visibleIds = $state<string[]>([]), selectedId = $state<string | null>(null), selectionVersion = $state(0), error = $state(''), loading = $state(true);
	let latest = 0;
	const shown = $derived(entries.filter((entry) => visibleIds.includes(entry.id)));
	const catById = $derived(new Map(categories.map((category) => [category.id, category])));
	const excluded = $derived(period.excluded.join(','));
	function select(id: string) {
		selectedId = id;
		selectionVersion += 1;
	}
	async function load() {
		const mine = ++latest;
		loading = true;
		try {
			const data = await ok(client.GET('/locations', { params: { query: { ...excludeQuery(), ...plannedQuery() } } }));
			if (mine !== latest) return;
			entries = data;
			error = '';
		} catch (err) {
			if (mine === latest) error = errorText(codeOf(err));
		} finally {
			if (mine === latest) loading = false;
		}
	}
	$effect(() => {
		excluded;
		void load();
	});
	$effect(() => {
		void ok(client.GET('/categories')).then((items) => (categories = items)).catch(() => (categories = []));
	});
</script>

<Shell title={t('nav.locations')} period allTime>
	<div class="h-full min-h-0">
		{#if error && !entries.length}<div class="p-4"><p role="alert" class="text-exp">{error}</p><button type="button" class="mt-3 min-h-11 rounded-lg px-3 text-sm font-semibold text-acc hover:bg-surface2" onclick={() => void load()}>{t('common.retry')}</button></div>
		{:else}<div class="relative h-full min-h-0 lg:grid lg:grid-cols-[minmax(0,1fr)_420px]">
			<div class="absolute inset-0 lg:static">{#if entries.length}<LocationMap {entries} {categories} {selectedId} {selectionVersion} onselect={select} onvisible={(ids) => (visibleIds = ids)} />{:else if loading}<div class="grid h-full place-items-center bg-surface2"><Loader size="lg" label={t('common.loading')} /></div>{:else}<div class="grid h-full place-items-center bg-surface2 text-muted">{t('locations.empty')}</div>{/if}</div>
			<section class="relative z-[600] inset-x-0 bottom-0 top-[55%] overflow-y-auto rounded-t-2xl border-t border-line bg-bg shadow-2xl lg:static lg:rounded-none lg:border-y-0 lg:border-l lg:shadow-none" aria-label={t('locations.in_area')}>
				<div class="grid place-items-center pt-2 lg:hidden"><span class="h-1.5 w-10 rounded-full bg-line"></span></div>
				<div class="flex items-center justify-between px-4 pb-2 pt-3"><h2 class="font-semibold">{t('locations.in_area')}</h2><span class="num text-xs text-muted">{t('locations.count', { n: String(shown.length) })}</span></div>
				<ul aria-label={t('locations.in_area')} class="mx-2 divide-y divide-line/60 overflow-hidden rounded-xl border border-line/60 bg-surface">{#each shown as entry (entry.id)}<li><LocationRow {entry} category={entry.category ? catById.get(entry.category.id) : undefined} selected={selectedId === entry.id} onselect={select} /></li>{/each}</ul>
				<p class="flex gap-1.5 px-4 py-3 text-xs text-muted"><Info class="size-4 shrink-0" aria-hidden="true" />{t('locations.coordinates_only')}</p>
			</section>
		</div>{/if}
	</div>
</Shell>
