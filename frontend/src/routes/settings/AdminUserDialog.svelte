<script lang="ts">
	import ProviderReauth from '#lib/ui/ProviderReauth.svelte';
	import { onMount, tick } from 'svelte';
	import { ArrowLeftRight, ChevronDown, CircleAlert, Info, Bell, ListChecks, TriangleAlert, UserX, X } from '@lucide/svelte';
	import { client, codeOf, ok, type Schemas } from '#lib/api.ts';
	import { errorText, i18n, t } from '#lib/i18n.svelte.ts';
	import Busy from '#lib/ui/Busy.svelte';
	import { busyKey } from '#lib/busy.svelte.ts';

	// One dialog for both admin actions on a user: delete (optionally handing accounts over first) and transfer.
	let {
		hasPassword,
		mode,
		user,
		counts,
		others,
		totp,
		ondone,
		onclose
	}: {
		hasPassword: boolean;
		mode: 'delete' | 'transfer';
		user: Schemas['UserOut'];
		counts: Schemas['PurgeCounts'];
		others: Schemas['UserOut'][];
		totp: boolean;
		ondone: (message: string) => void;
		onclose: () => void;
	} = $props();
	const bz = busyKey();
	let dialog: HTMLDialogElement;
	let password = $state(''),
		code = $state(''),
		typed = $state(''),
		error = $state(''),
		handOver = $state(true),
		// svelte-ignore state_referenced_locally
		to = $state(others[0]?.id ?? ''),
		// svelte-ignore state_referenced_locally
		picked = $state(new Set<string>(counts.owned.map((a) => a.id))),
		picking = $state(false);
	const word = $derived(i18n.lang === 'es' ? 'ELIMINAR' : 'DELETE');
	const del = $derived(mode === 'delete');
	const blocked = $derived(del && counts.last_admin);
	// Whether accounts change hands in this submit: always for a transfer, optionally before a delete.
	const handing = $derived(!del || (handOver && counts.owned.length > 0 && others.length > 0));
	const chosen = $derived(counts.owned.filter((a) => picked.has(a.id)));
	const target = $derived(others.find((o) => o.id === to));
	const typedOk = $derived(typed.trim() === 'ELIMINAR' || typed.trim() === 'DELETE');
	const armed = $derived(!blocked && (!hasPassword || password !== '') && (!totp || code.trim() !== '') && (!del || typedOk) && (!handing || (to !== '' && chosen.length > 0)));
	const n = (v: number) => v.toLocaleString(i18n.lang);
	const people = (a: Schemas['OwnedAccount']) => a.shared_with.map((s) => s.name).join(', ');
	const perms = (a: Schemas['OwnedAccount']) => [...new Set(a.shared_with.map((s) => t(s.permission === 'edit' ? 'purge.perm.edit' : 'purge.perm.view')))].join(', ');
	const shared = $derived(counts.owned.filter((a) => a.shared_with.length));
	const input = 'min-h-11 w-full rounded-lg border border-line bg-surface2 px-3 text-[15px]';
	const btn = 'inline-flex min-h-11 items-center justify-center gap-2 rounded-lg border border-line px-4 text-sm font-semibold';
	const parts = (s: string) => s.split('**');

	onMount(async () => {
		await tick();
		dialog.showModal();
	});
	const toggle = (id: string) => {
		const next = new Set(picked);
		if (!next.delete(id)) next.add(id);
		picked = next;
	};

	async function submit(e: SubmitEvent) {
		e.preventDefault();
		if (!armed) return;
		error = '';
		const base = { password, totp_code: totp ? code.trim() : undefined };
		try {
			if (del) {
				await ok(client.POST('/admin/users/{id}/delete', { params: { path: { id: user.id } }, body: { ...base, confirmation: typed.trim(), transfer: handing ? { to, account_ids: chosen.map((a) => a.id) } : undefined } }));
				dialog.close();
				ondone(t('au.del.title', { name: user.name }));
			} else {
				const out = await ok(client.POST('/admin/users/{id}/transfer', { params: { path: { id: user.id } }, body: { ...base, to, account_ids: chosen.map((a) => a.id) } }));
				dialog.close();
				ondone(t(out.transferred === 1 ? 'au.tr.done1' : 'au.tr.done', { n: n(out.transferred), to: target?.name ?? '' }));
			}
		} catch (err) {
			error = errorText(codeOf(err));
		}
		// The password never stays in the field, whether the call worked or not.
		password = code = '';
	}
</script>

{#snippet rich(s: string)}{#each parts(s) as part, i (i)}{#if i % 2}<span class="num font-semibold">{part}</span>{:else}{part}{/if}{/each}{/snippet}

{#snippet owner()}
	<div>
		<label for="au-to" class="mb-1.5 block text-sm font-semibold">{t('au.new_owner')}</label>
		<div class="relative">
			<select id="au-to" class="{input} appearance-none pr-10" disabled={bz.is('go')} bind:value={to}>
				{#each others as o (o.id)}<option value={o.id}>{o.name} · {o.email}</option>{/each}
			</select>
			<ChevronDown class="pointer-events-none absolute right-3 top-1/2 size-4 -translate-y-1/2 text-muted" aria-hidden="true" />
		</div>
		<p class="mt-1.5 text-xs text-muted">{others.length ? t('au.new_owner.hint') : t('au.no_owner')}</p>
	</div>
{/snippet}

{#snippet accountRows()}
	<ul class="divide-y divide-line rounded-xl border border-line">
		{#each counts.owned as a (a.id)}
			<li>
				<label class="flex min-h-14 items-center gap-3 px-3 py-2">
					<input type="checkbox" class="size-5 accent-[var(--acc)]" checked={picked.has(a.id)} disabled={bz.is('go')} onchange={() => toggle(a.id)} />
					<span class="min-w-0 flex-1">
						<span class="flex items-center gap-1.5 text-[15px]">{a.name}</span>
						<span class="text-xs text-muted">{t('au.tr.mov', { n: n(a.movements) })} · {a.shared_with.length ? t('au.tr.shared', { people: people(a), perm: perms(a) }) : t('au.tr.private')}</span>
					</span>
				</label>
			</li>
		{/each}
	</ul>
{/snippet}

<dialog bind:this={dialog} onclose={onclose} aria-labelledby="au-title" class="m-auto max-h-[calc(100dvh-2rem)] w-[min(100%-2rem,32rem)] rounded-xl border border-line/60 bg-surface p-0 text-ink shadow-2xl backdrop:bg-black/50">
	<form onsubmit={(e) => bz.run('go', () => submit(e))} class="flex flex-col gap-4 p-5">
		<div class="flex items-start justify-between gap-3">
			<div class="flex min-w-0 items-center gap-3">
				<span class="grid size-10 shrink-0 place-items-center rounded-full {del ? 'bg-exp/10 text-exp' : 'bg-acc/15 text-acct'}">{#if del}<TriangleAlert class="size-5" />{:else}<ArrowLeftRight class="size-5" />{/if}</span>
				<h3 id="au-title" class="text-lg font-semibold">{t(del ? 'au.del.title' : 'au.tr.title', { name: user.name })}</h3>
			</div>
			<button type="button" class="-mr-2 -mt-2 grid size-11 place-items-center text-muted" aria-label={t('profile.close')} disabled={bz.is('go')} onclick={() => dialog.close()}><X class="size-5" /></button>
		</div>

		{#if blocked}
			<div role="alert" class="flex gap-3 rounded-xl border border-exp bg-exp/10 p-3 text-sm">
				<CircleAlert class="mt-0.5 size-5 shrink-0 text-exp" />
				<p><span class="block font-semibold">{t('au.del.last.title')}</span>{t('au.del.last.body')}</p>
			</div>
		{/if}

		{#if del}
			<p class="text-sm">{@render rich(t('au.del.summary', { email: counts.email, accounts: n(counts.accounts), movements: n(counts.movements) }))}</p>
			{#if shared.length}
				<div class="rounded-xl border border-amber-500/50 bg-amber-500/10 p-3 text-sm">
					<div class="flex gap-3"><TriangleAlert class="mt-0.5 size-5 shrink-0 text-amber-600 dark:text-amber-400" /><p class="font-semibold">{t('purge.shared.title', { n: n(shared.length) })}</p></div>
					<ul class="ml-8 mt-2 space-y-1.5">
						{#each shared as a (a.id)}
							<li class="flex justify-between gap-3"><span>{a.name} <span class="text-muted">· {t('purge.shared.with', { people: people(a), perm: perms(a) })}</span></span><span class="num shrink-0 text-muted">{t('purge.shared.mov', { n: n(a.movements) })}</span></li>
						{/each}
					</ul>
					<p class="ml-8 mt-2 text-xs text-muted">{t('au.del.shared.note', { name: user.name })}</p>
				</div>
			{/if}
			{#if counts.owned.length && others.length}
				<div class="space-y-3 rounded-xl bg-surface2 p-3">
					<label class="flex min-h-11 items-start gap-3 text-sm">
						<input type="checkbox" class="mt-0.5 size-5 accent-[var(--acc)]" disabled={bz.is('go')} bind:checked={handOver} />
						<span><span class="block font-semibold">{t('au.del.transfer')}</span><span class="text-xs text-muted">{t('au.del.transfer.sub', { name: user.name })}</span></span>
					</label>
					{#if handOver}
						{@render owner()}
						<button type="button" class="{btn} w-full bg-surface sm:w-auto" aria-expanded={picking} onclick={() => (picking = !picking)}><ListChecks class="size-4" />{t('au.pick', { n: n(chosen.length), total: n(counts.owned.length) })}</button>
						{#if picking}{@render accountRows()}{/if}
					{/if}
				</div>
			{/if}
		{:else}
			<p class="text-sm">{t('au.tr.intro')}</p>
			{#if counts.owned.length}
				{@render accountRows()}
				{@render owner()}
				<p class="flex gap-2 rounded-lg bg-surface2 px-3 py-2 text-xs text-muted"><Info class="size-4 shrink-0" /><span>{t('au.tr.note1', { name: user.name })}</span></p>
				{#if target && chosen.length}<p class="flex gap-2 rounded-lg bg-acc/10 px-3 py-2 text-xs"><Bell class="size-4 shrink-0" /><span>{@render rich(t(chosen.length === 1 ? 'au.tr.note2_1' : 'au.tr.note2', { to: target.name, n: n(chosen.length) }))}</span></p>{/if}
			{:else}<p class="text-sm text-muted">{t('au.tr.none')}</p>{/if}
		{/if}

		<div class="space-y-4">
			<div>
				{#if hasPassword}<label for="au-pw" class="mb-1.5 block text-sm font-semibold">{t('au.field.password')}</label>
				<input id="au-pw" class={input} type="password" autocomplete="current-password" disabled={bz.is('go')} bind:value={password} />{:else}<ProviderReauth />{/if}
			</div>
			{#if totp}
				<div>
					<label for="au-code" class="mb-1.5 block text-sm font-semibold">{t('au.field.code')}</label>
					<input id="au-code" class="{input} num tracking-widest" autocomplete="one-time-code" disabled={bz.is('go')} bind:value={code} />
					<p class="mt-1.5 text-xs text-muted">{t('au.field.code.hint')}</p>
				</div>
			{/if}
			{#if del}
				<div>
					<label for="au-word" class="mb-1.5 block text-sm font-semibold">{@render rich(t('au.field.type', { word }))}</label>
					<input id="au-word" class="{input} num tracking-wide" placeholder={word} autocomplete="off" disabled={bz.is('go')} bind:value={typed} />
				</div>
			{/if}
		</div>

		{#if error}<p role="alert" class="flex items-center gap-1.5 text-sm text-exp"><CircleAlert class="size-4 shrink-0" />{error}</p>{/if}
		<div class="flex flex-col-reverse gap-2 sm:flex-row sm:justify-end">
			<button type="button" class={btn} disabled={bz.is('go')} onclick={() => dialog.close()}>{t('common.cancel')}</button>
			{#if del}
				<button class="{btn} border-transparent bg-[#be123c] text-white disabled:cursor-not-allowed disabled:opacity-40" disabled={!armed || bz.is('go')} aria-busy={bz.is('go')}><Busy busy={bz.is('go')} label={t('au.del.working')}><UserX class="size-4" />{t('au.del.btn')}</Busy></button>
			{:else}
				<button class="{btn} border-transparent bg-acc text-white disabled:cursor-not-allowed disabled:opacity-40" disabled={!armed || bz.is('go')} aria-busy={bz.is('go')}><Busy busy={bz.is('go')} label={t('au.tr.working')}><ArrowLeftRight class="size-4" />{chosen.length === 1 ? t('au.tr.btn1') : t('au.tr.btn', { n: n(chosen.length) })}</Busy></button>
			{/if}
		</div>
	</form>
</dialog>
