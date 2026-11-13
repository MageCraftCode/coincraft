<script lang="ts">
	import { Archive, ArchiveRestore, Lock, Pencil, Trash2 } from '@lucide/svelte';
	import { client, codeOf, ok, type Schemas } from '#lib/api.ts';
	import { CATEGORY_ICONS, iconFor } from '#lib/categoryIcons.ts';
	import { errorText, t } from '#lib/i18n.svelte.ts';
	import Loader from '#lib/ui/Loader.svelte';
	import Busy from '#lib/ui/Busy.svelte';
	import { busyKey } from '#lib/busy.svelte.ts';
	const bz = busyKey();

	type Cat = Schemas['CategoryOut'];
	// Fixed palette (lowercase #rrggbb, the only form the API accepts).
	const COLORS = ['#ef4444', '#f97316', '#f59e0b', '#eab308', '#84cc16', '#22c55e', '#14b8a6', '#06b6d4', '#3b82f6', '#6366f1', '#a855f7', '#ec4899'];
	let cats = $state<Cat[]>([]),
		tags = $state<Schemas['TagOut'][]>([]),
		kind = $state<'expense' | 'income'>('expense'),
		error = $state(''),
		loaded = $state(false),
		// `editing` is a category id, 'new', or null; the form fields below belong to it.
		editing = $state<string | null>(null),
		name = $state(''),
		icon = $state<string | null | undefined>('tag'),
		color = $state<string | null | undefined>(COLORS[8]),
		orig = $state<Cat | null>(null),
		tagName = $state(''),
		editingTag = $state<string | null>(null),
		tagEdit = $state('');
	const shown = $derived(cats.filter((c) => c.kind === kind));

	async function run(f: () => Promise<unknown>) {
		error = '';
		try {
			await f();
			[cats, tags] = await Promise.all([ok(client.GET('/categories')), ok(client.GET('/tags'))]);
			loaded = true;
			return true;
		} catch (err) {
			if (codeOf(err) !== 'unauthorized') error = errorText(codeOf(err));
			return false;
		}
	}
	$effect(() => {
		void run(async () => {});
	});
	// Imported categories may carry an icon/colour outside the pickers: keep them, and send only what the user changed.
	function edit(c: Cat | null) {
		editing = c ? c.id : 'new';
		orig = c;
		name = c?.name ?? '';
		icon = c ? c.icon : 'tag';
		color = c ? c.color : COLORS[8];
	}
	const icons = $derived([...(orig?.icon && !(orig.icon in CATEGORY_ICONS) ? [[orig.icon, iconFor(null)] as const] : []), ...Object.entries(CATEGORY_ICONS)]);
	const colors = $derived(orig?.color && !COLORS.includes(orig.color) ? [orig.color, ...COLORS] : COLORS);
	async function save(e: SubmitEvent) {
		e.preventDefault();
		const patch = orig ? { ...(name !== orig.name && { name }), ...(icon !== orig.icon && { icon }), ...(color !== orig.color && { color }) } : {};
		const done = orig ? !Object.keys(patch).length || (await run(() => client.PATCH('/categories/{id}', { params: { path: { id: orig!.id } }, body: patch }))) : await run(() => client.POST('/categories', { body: { name, icon, color, kind } }));
		if (done) editing = null;
	}
	const archive = (c: Cat) => run(() => client.PATCH('/categories/{id}', { params: { path: { id: c.id } }, body: { archived: !c.archived } }));
	const remove = (c: Cat) => confirm(t('cat.delete_confirm', { name: c.name })) && run(() => client.DELETE('/categories/{id}', { params: { path: { id: c.id } } }));

	const addTag = async (e: SubmitEvent) => {
		e.preventDefault();
		if (await run(() => client.POST('/tags', { body: { name: tagName } }))) tagName = '';
	};
	const renameTag = async (e: SubmitEvent) => {
		e.preventDefault();
		if (await run(() => client.PATCH('/tags/{id}', { params: { path: { id: editingTag! } }, body: { name: tagEdit } }))) editingTag = null;
	};
	const archiveTag = (g: Schemas['TagOut']) => run(() => client.PATCH('/tags/{id}', { params: { path: { id: g.id } }, body: { archived: !g.archived } }));
	const removeTag = (g: Schemas['TagOut']) => confirm(t('cat.delete_confirm', { name: g.name })) && run(() => client.DELETE('/tags/{id}', { params: { path: { id: g.id } } }));

	const card = 'rounded-xl border border-line/60 bg-surface';
	const input = 'min-h-11 rounded-lg border border-line bg-surface2 px-3';
	const iconBtn = 'grid size-11 place-items-center rounded-lg text-muted hover:text-ink';
	const primary = 'inline-flex min-h-11 items-center rounded-lg bg-acc px-4 text-sm font-semibold text-white';
</script>

<div class="flex flex-col gap-6">
	{#if error}<p role="alert" class="text-exp">{error}</p>{/if}

	<section class="flex flex-col gap-3" aria-labelledby="cat-title">
		<div class="flex flex-wrap items-center justify-between gap-3">
			<h2 id="cat-title" class="font-semibold">{t('cat.title')}</h2>
			<div role="radiogroup" aria-label={t('cat.kind')} class="inline-flex rounded-lg bg-surface2 p-1 text-sm font-medium">
				{#each ['expense', 'income'] as const as k (k)}
					<button type="button" role="radio" aria-checked={kind === k} class="min-h-11 rounded-md px-4 {kind === k ? 'bg-surface font-semibold shadow-sm' : 'text-muted'}" onclick={() => ((kind = k), (editing = null))}>{t(`cat.${k}`)}</button>
				{/each}
			</div>
		</div>

		{#snippet editor()}
			<form onsubmit={(e) => bz.run('cat', () => save(e))} class="{card} flex flex-col gap-3 p-4">
				<label class="flex flex-col gap-1">{t('common.name')}<input class={input} maxlength="60" required bind:value={name} /></label>
				<div role="radiogroup" aria-label={t('cat.icon')} class="flex flex-wrap gap-1">
					{#each icons as [key, Icon] (key)}
						<button type="button" role="radio" aria-checked={icon === key} aria-label={key} class="grid size-11 place-items-center rounded-lg {icon === key ? 'bg-surface2 ring-2 ring-acc' : 'text-muted'}" onclick={() => (icon = key)}><Icon class="size-5" aria-hidden="true" /></button>
					{/each}
				</div>
				<div role="radiogroup" aria-label={t('cat.color')} class="flex flex-wrap gap-1">
					{#each colors as c (c)}
						<button type="button" role="radio" aria-checked={color === c} aria-label={c} class="grid size-11 place-items-center rounded-full {color === c ? 'ring-2 ring-acc' : ''}" onclick={() => (color = c)}><span class="size-7 rounded-full" style="background:{c}"></span></button>
					{/each}
				</div>
				<div class="flex justify-end gap-2">
					<button type="button" class="min-h-11 rounded-lg border border-line px-4 text-sm" onclick={() => (editing = null)}>{t('common.cancel')}</button>
					<button class={primary} aria-busy={bz.is('cat')} disabled={bz.is('cat')}><Busy busy={bz.is('cat')} label={t('common.saving')}>{t('common.save')}</Busy></button>
				</div>
			</form>
		{/snippet}

		{#if editing === 'new'}{@render editor()}{:else}<button type="button" class="{primary} self-start" onclick={() => edit(null)}>{t('cat.new')}</button>{/if}

		{#if !loaded && !error}<Loader label={t('common.loading')} />{/if}
		<ul class="{card} divide-y divide-line/60">
			{#each shown as c (c.id)}
				{@const Icon = iconFor(c.icon)}
				<li class="flex flex-col gap-3 px-4 py-2 {c.archived ? 'opacity-60' : ''}">
					<div class="flex items-center gap-3">
						<span class="grid size-10 shrink-0 place-items-center rounded-full text-white" style="background:{c.color ?? '#64748b'}"><Icon class="size-5" aria-hidden="true" /></span>
						<span class="min-w-0 flex-1 break-words">{c.name}{c.archived ? ` · ${t('cat.archived')}` : ''}</span>
						{#if c.system}
							<span class="inline-flex items-center gap-1 text-xs text-muted"><Lock class="size-4" aria-hidden="true" />{t('cat.system')}</span>
						{:else}
							<button type="button" class={iconBtn} aria-label={t('cat.edit_named', { name: c.name })} onclick={() => edit(c)}><Pencil class="size-5" aria-hidden="true" /></button>
							<button type="button" class={iconBtn} aria-label={t(c.archived ? 'cat.restore_named' : 'cat.archive_named', { name: c.name })} onclick={() => archive(c)}>{#if c.archived}<ArchiveRestore class="size-5" aria-hidden="true" />{:else}<Archive class="size-5" aria-hidden="true" />{/if}</button>
							<button type="button" class="{iconBtn} text-exp" aria-label={t('cat.delete_named', { name: c.name })} onclick={() => remove(c)}><Trash2 class="size-5" aria-hidden="true" /></button>
						{/if}
					</div>
					{#if editing === c.id}{@render editor()}{/if}
				</li>
			{/each}
		</ul>
	</section>

	<section class="flex flex-col gap-3" aria-labelledby="tag-title">
		<h2 id="tag-title" class="font-semibold">{t('tag.title')}</h2>
		<form onsubmit={(e) => bz.run('tag', () => addTag(e))} class="flex gap-2">
			<input class="{input} min-w-0 flex-1" aria-label={t('tag.name')} maxlength="60" required bind:value={tagName} />
			<button class={primary} aria-busy={bz.is('tag')} disabled={bz.is('tag')}><Busy busy={bz.is('tag')} label={t('common.working')}>{t('tag.new')}</Busy></button>
		</form>
		<ul class="{card} divide-y divide-line/60">
			{#each tags as g (g.id)}
				<li class="flex items-center gap-2 px-4 py-2 {g.archived ? 'opacity-60' : ''}">
					{#if editingTag === g.id}
						<form onsubmit={(e) => bz.run('rename', () => renameTag(e))} class="flex min-w-0 flex-1 gap-2">
							<input class="{input} min-w-0 flex-1" aria-label={t('tag.name')} maxlength="60" required bind:value={tagEdit} />
							<button class={primary} aria-busy={bz.is('rename')} disabled={bz.is('rename')}><Busy busy={bz.is('rename')} label={t('common.saving')}>{t('common.save')}</Busy></button>
						</form>
					{:else}
						<span class="min-w-0 flex-1 break-words">{g.name}{g.archived ? ` · ${t('cat.archived')}` : ''}</span>
						<button type="button" class={iconBtn} aria-label={t('cat.edit_named', { name: g.name })} onclick={() => ((editingTag = g.id), (tagEdit = g.name))}><Pencil class="size-5" aria-hidden="true" /></button>
						<button type="button" class={iconBtn} aria-label={t(g.archived ? 'cat.restore_named' : 'cat.archive_named', { name: g.name })} onclick={() => archiveTag(g)}>{#if g.archived}<ArchiveRestore class="size-5" aria-hidden="true" />{:else}<Archive class="size-5" aria-hidden="true" />{/if}</button>
						<button type="button" class="{iconBtn} text-exp" aria-label={t('cat.delete_named', { name: g.name })} onclick={() => removeTag(g)}><Trash2 class="size-5" aria-hidden="true" /></button>
					{/if}
				</li>
			{/each}
		</ul>
	</section>
</div>
