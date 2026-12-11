<script lang="ts">
	import { ChevronDown, ChevronUp, CircleAlert, CircleCheck, Clock, Database, ExternalLink, BookOpen, GitBranch, PlugZap, RefreshCw } from '@lucide/svelte';
	import Loader from '#lib/ui/Loader.svelte';
	import Logo from '#lib/ui/Logo.svelte';
	import { ApiError, client, type Schemas } from '#lib/api.ts';
	import { connectivity } from '#lib/connectivity.svelte.ts';
	import { i18n, t, type Key } from '#lib/i18n.svelte.ts';

	// null: the server could not be asked (offline), so the database state is unknown.
	let info = $state<Schemas['AboutOut'] | null>(null);
	let busy = $state(false);
	let loaded = $state(false);
	// Exactly 500: the app answered but could not do its work (the session lookup needs the database). A proxy 502/503/504 means the app is down.
	let serverError = $state(false);
	let expanded = $state(false);
	const check = async () => {
		busy = true;
		serverError = false;
		info = (
			await client.GET('/about').catch((e) => {
				serverError = e instanceof ApiError && e.status === 500;
				return { data: undefined };
			})
		).data ?? null;
		busy = false;
		loaded = true;
	};
	$effect(() => {
		void check();
	});

	const card = 'flex flex-col gap-4 rounded-xl border border-line/60 bg-surface p-4 lg:p-6';
	const row = 'flex min-h-14 items-center justify-between gap-4 border-t border-line/60 py-3';
	const btn = 'inline-flex min-h-11 items-center gap-2 self-start rounded-lg border border-line px-4 text-sm font-semibold';
	const chip = 'inline-flex shrink-0 items-center gap-1.5 whitespace-nowrap rounded-full px-2.5 py-1 text-sm font-semibold';
	// A 500 flips the store to serverUnavailable, but the server did answer.
	const connected = $derived(connectivity.status === 'online' || serverError);
	const dbFailing = $derived(serverError || info?.database === 'failing');

	const PER_GROUP = 2;
	const groups = $derived(info?.notes?.groups ?? []);
	const hidden = $derived(groups.reduce((n, g) => n + Math.max(0, g.items.length - PER_GROUP), 0));
	// Only **bold** and `code` marks arrive from the backend; render them as elements, never as HTML.
	const marks = (s: string) => s.split(/(\*\*.+?\*\*|`.+?`)/).map((p) => (p.startsWith('**') ? { k: 'b', s: p.slice(2, -2) } : p.startsWith('`') ? { k: 'c', s: p.slice(1, -1) } : { k: '', s: p }));
	const shortUrl = (u: string) => u.replace(/^https?:\/\//, '').replace(/\/$/, '');
	const links = $derived(
		info
			? [
					{ icon: BookOpen, label: t('about.docs'), url: info.docs_url },
					{ icon: GitBranch, label: t('about.repo'), url: info.repo_url }
				]
			: []
	);
</script>

{#if !loaded}
	<Loader size="lg" label={t('common.loading')} />
{:else}
<div class="flex flex-col gap-4">
	{#if info}
		<section aria-labelledby="h-ver" class={card}>
			<div class="flex items-center gap-3">
				<span class="grid size-12 shrink-0 place-items-center rounded-xl bg-surface2"><Logo class="size-8 shrink-0" /></span>
				<h2 id="h-ver" class="text-xl font-semibold">{t('about.name')}</h2>
			</div>
			<dl class="-mb-3 flex flex-col">
				<div class={row}><dt class="text-sm text-muted">{t('about.version_label')}</dt><dd class="num text-sm font-semibold" data-testid="about-version">{info.version}</dd></div>
				<div class={row}><dt class="text-sm text-muted">{t('about.build')}</dt><dd class="font-mono text-sm font-semibold" data-testid="about-commit">{info.commit.match(/-g([0-9a-f]+)/)?.[1] ?? info.commit}</dd></div>
				<div class={row}><dt class="text-sm text-muted">{t('about.build_date')}</dt><dd class="num text-sm font-semibold">{info.build_date}</dd></div>
			</dl>
		</section>
	{/if}

	<section id="status" aria-labelledby="h-status" class={card}>
		<h2 id="h-status" class="text-xl font-semibold">{t('about.status')}</h2>
		<div role="status" class="-mt-1 flex flex-col">
			<div class={row}>
				<span class="flex items-center gap-2 text-sm"><Database class="size-4 text-muted" aria-hidden="true" />{t('about.database')}</span>
				{#if !info && !dbFailing}
					<span class="{chip} bg-surface2 text-muted"><Clock class="size-4" aria-hidden="true" />{t('about.db_unchecked')}</span>
				{:else}
					<span class="{chip} {dbFailing ? 'bg-exp/15' : 'bg-inc/15'} text-ink">
						{#if dbFailing}<CircleAlert class="size-4 text-exp" aria-hidden="true" />{:else}<CircleCheck class="size-4 text-inc" aria-hidden="true" />{/if}
						{t(dbFailing ? 'about.db_failing' : 'about.db_ok')}
					</span>
				{/if}
			</div>
			<div class={row}>
				<span class="flex items-center gap-2 text-sm"><PlugZap class="size-4 text-muted" aria-hidden="true" />{t('about.connection')}</span>
				<span class="{chip} {connected ? 'bg-inc/15' : 'bg-exp/15'} text-ink">
					{#if connected}<CircleCheck class="size-4 text-inc" aria-hidden="true" />{:else}<CircleAlert class="size-4 text-exp" aria-hidden="true" />{/if}
					{t(connected ? 'about.connected' : 'about.disconnected')}
				</span>
			</div>
		</div>
		{#if dbFailing}<p class="text-sm text-muted">{t('about.hint_db')}</p>{:else if !info}<p class="text-sm text-muted">{t('about.hint_offline')}</p>{/if}
		<div class="flex flex-wrap items-center gap-x-4 gap-y-2">
			<button type="button" class={btn} disabled={busy} onclick={check}><RefreshCw class="size-4" aria-hidden="true" />{t('about.recheck')}</button>
			{#if info}<span class="num text-sm text-muted">{t('about.checked', { at: info.checked_at })}</span>{/if}
		</div>
	</section>

	{#if info}
		<section id="notes" aria-labelledby="h-notes" class={card}>
			<div>
				<h2 id="h-notes" class="text-xl font-semibold">{t('about.notes')}</h2>
				{#if info.notes}<p class="mt-1 text-sm text-muted"><span class="num">{info.version} · {info.notes.released}</span>. {t('about.notes_english')}</p>{/if}
			</div>
			{#if info.notes}
				<div id="notes-body" lang="en" class="flex flex-col gap-5">
					{#each groups as g (g.kind)}
						<div>
							<h3 class="flex items-center gap-2 text-sm font-semibold">
								<span lang={i18n.lang}>{t(('about.kind.' + g.kind) as Key)}</span>
								<span class="num rounded-full bg-surface2 px-2 py-0.5 text-xs font-semibold text-muted"><span class="sr-only">{t('about.n_changes', { n: String(g.items.length) })}</span><span aria-hidden="true">{g.items.length}</span></span>
							</h3>
							<ul class="mt-2 list-disc space-y-2 pl-5 text-sm leading-relaxed marker:text-muted">
								{#each expanded ? g.items : g.items.slice(0, PER_GROUP) as item (item)}
									<li>{#each marks(item) as m, i (i)}{#if m.k === 'b'}<strong class="font-semibold">{m.s}</strong>{:else if m.k === 'c'}<code class="rounded bg-surface2 px-1 py-0.5 font-mono text-[13px]">{m.s}</code>{:else}{m.s}{/if}{/each}</li>
								{/each}
							</ul>
						</div>
					{/each}
				</div>
				{#if hidden > 0}
					<button type="button" class={btn} aria-expanded={expanded} aria-controls="notes-body" onclick={() => (expanded = !expanded)}>
						{#if expanded}<ChevronUp class="size-4" aria-hidden="true" />{t('about.less')}{:else}<ChevronDown class="size-4" aria-hidden="true" />{t('about.more', { n: String(hidden) })}{/if}
					</button>
				{/if}
			{:else}
				<p class="text-sm text-muted">{t('about.no_notes')}</p>
			{/if}
		</section>

		<section aria-labelledby="h-links" class={card}>
			<h2 id="h-links" class="text-xl font-semibold">{t('about.links')}</h2>
			<div class="-mt-2 flex flex-col">
				{#each links as l (l.url)}
					<a href={l.url} target="_blank" rel="noopener noreferrer" class="flex min-h-14 items-center gap-3 border-t border-line/60 py-2 first:border-t-0">
						<span class="grid size-10 shrink-0 place-items-center rounded-lg bg-surface2 text-acct"><l.icon class="size-5" aria-hidden="true" /></span>
						<span class="min-w-0 flex-1"><span class="block font-semibold">{l.label}</span><span class="block truncate text-sm text-muted">{shortUrl(l.url)}</span></span>
						<span class="sr-only">{t('about.new_tab')}</span>
						<ExternalLink class="size-4 text-muted" aria-hidden="true" />
					</a>
				{/each}
			</div>
		</section>
	{/if}
</div>
{/if}
