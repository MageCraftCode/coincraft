<script lang="ts">
	import ProviderReauth from '#lib/ui/ProviderReauth.svelte';
	import { onMount, tick } from 'svelte';
	import { CircleAlert, Download, Info, Check, TriangleAlert, Trash2, UserX, X } from '@lucide/svelte';
	import { goto } from '$app/navigation';
	import { client, codeOf, ok, type Schemas } from '#lib/api.ts';
	import { makeAndDownload } from '#lib/exports.ts';
	import { errorText, i18n, t, type Key } from '#lib/i18n.svelte.ts';
	import Busy from '#lib/ui/Busy.svelte';
	import { busyKey } from '#lib/busy.svelte.ts';

	// One dialog for the three purges: all my movements, my user, one account's movements.
	let {
		hasPassword,
		mode,
		counts,
		totp,
		account,
		ondone,
		onclose
	}: {
		hasPassword: boolean;
		mode: 'movements' | 'user' | 'account';
		counts: Schemas['PurgeCounts'];
		totp: boolean;
		account?: Schemas['OwnedAccount'];
		ondone: (out: Schemas['PurgeOut']) => void;
		onclose: () => void;
	} = $props();
	const bz = busyKey();
	let dialog: HTMLDialogElement;
	let password = $state(''),
		code = $state(''),
		typed = $state(''),
		error = $state('');
	const word = $derived(mode === 'account' ? (account?.name ?? '') : t('purge.word'));
	const blocked = $derived(mode === 'user' && counts.last_admin);
	const armed = $derived(!blocked && typed.trim() === word && (!hasPassword || password !== '') && (!totp || code.trim() !== ''));
	const n = (v: number) => v.toLocaleString(i18n.lang);
	// Accounts shared with other people: they vanish for them when my user goes.
	const sharedAccounts = $derived(counts.owned.filter((a) => a.shared_with.length));
	const people = (a: Schemas['OwnedAccount']) => a.shared_with.map((s) => s.name).join(', ');
	const perms = (a: Schemas['OwnedAccount']) => [...new Set(a.shared_with.map((s) => t(s.permission === 'edit' ? 'purge.perm.edit' : 'purge.perm.view')))].join(', ');
	const vars = $derived({
		movements: n(account?.movements ?? counts.movements),
		accounts: n(counts.accounts),
		plans: n(account?.plans ?? counts.plans),
		files: n(account?.attachments ?? counts.attachments),
		email: counts.email,
		name: account?.name ?? ''
	});
	const title = $derived(t(mode === 'user' ? 'purge.user.dialog' : mode === 'account' ? 'purge.acct.dialog' : 'purge.mov.dialog', vars));
	const summary = $derived(t(mode === 'user' ? 'purge.user.summary' : mode === 'account' ? 'purge.acct.summary' : 'purge.mov.summary', vars));
	const dels = $derived((mode === 'account' ? ['purge.acct.del1', 'purge.acct.del2'] : ['purge.mov.del1', 'purge.mov.del2', 'purge.mov.del3']) as Key[]);
	const keeps = $derived((mode === 'account' ? ['purge.acct.keep1', 'purge.acct.keep2', 'purge.acct.keep3'] : ['purge.mov.keep1', 'purge.mov.keep2', 'purge.mov.keep3', 'purge.mov.keep4']) as Key[]);
	const input = 'min-h-11 w-full rounded-lg border border-line bg-surface2 px-3 text-[15px]';
	const btn = 'inline-flex min-h-11 items-center justify-center gap-2 rounded-lg border border-line px-4 text-sm font-semibold';

	onMount(async () => {
		await tick();
		dialog.showModal();
	});

	// Bold marks in the translated text: **like this**.
	const parts = (s: string) => s.split('**');

	async function backup() {
		error = '';
		try {
			const all = await ok(client.GET('/accounts'));
			// Only what this purge touches: accounts I do not own (or, for one account, every other) stay out of the file.
			const mine = new Set(mode === 'account' ? [account!.id] : counts.owned.map((a) => a.id));
			const day = (d: Date) => d.toISOString().slice(0, 10);
			const from = new Date();
			from.setUTCMonth(from.getUTCMonth() - 119);
			await makeAndDownload({
				format: 'csv',
				kinds: ['expense', 'income', 'transfer', 'adjustment'],
				attachments: true,
				from: day(from),
				to: day(new Date()),
				exclude: all.filter((a) => !mine.has(a.id)).map((a) => a.id),
				categories: [],
				tags: []
			});
		} catch (e) {
			error = errorText(codeOf(e));
		}
	}

	async function submit(e: SubmitEvent) {
		e.preventDefault();
		if (!armed) return;
		error = '';
		const body = { password, totp_code: totp ? code.trim() : undefined, confirmation: typed.trim() };
		try {
			if (mode === 'user') {
				await ok(client.POST('/me/purge/user', { body }));
				await goto('/login');
				return;
			}
			const out = await ok(mode === 'account' ? client.POST('/accounts/{id}/purge', { params: { path: { id: account!.id } }, body }) : client.POST('/me/purge/movements', { body }));
			dialog.close();
			ondone(out);
		} catch (err) {
			error = errorText(codeOf(err));
		}
		// The password never stays in the field, whether the call worked or not.
		password = '';
	}
</script>

{#snippet rich(s: string)}{#each parts(s) as part, i (i)}{#if i % 2}<span class="num font-semibold">{part}</span>{:else}{part}{/if}{/each}{/snippet}

{#snippet list(heading: string, tone: string, rows: Key[], Icon: typeof X, border: string)}
	<div class="rounded-xl border {border} p-3">
		<p class="mb-2 text-xs font-semibold uppercase tracking-wide {tone}">{heading}</p>
		<ul class="space-y-2">
			{#each rows as k (k)}<li class="flex gap-2.5 text-sm"><Icon class="mt-0.5 size-4 shrink-0 {tone}" /><span>{t(k)}</span></li>{/each}
		</ul>
	</div>
{/snippet}

<dialog bind:this={dialog} onclose={onclose} aria-labelledby="purge-title" class="m-auto max-h-[calc(100dvh-2rem)] w-[min(100%-2rem,32rem)] rounded-xl border border-line/60 bg-surface p-0 text-ink shadow-2xl backdrop:bg-black/50">
	<form onsubmit={(e) => bz.run('go', () => submit(e))} class="flex flex-col gap-4 p-5">
		<div class="flex items-start justify-between gap-3">
			<div class="flex min-w-0 items-center gap-3">
				<span class="grid size-10 shrink-0 place-items-center rounded-full bg-exp/10 text-exp"><TriangleAlert class="size-5" /></span>
				<h3 id="purge-title" class="text-lg font-semibold">{title}</h3>
			</div>
			<button type="button" class="-mr-2 -mt-2 grid size-11 place-items-center text-muted" aria-label={t('profile.close')} disabled={bz.is('go')} onclick={() => dialog.close()}><X class="size-5" /></button>
		</div>

		{#if blocked}
			<div role="alert" class="flex gap-3 rounded-xl border border-exp bg-exp/10 p-3 text-sm">
				<CircleAlert class="mt-0.5 size-5 shrink-0 text-exp" />
				<p><span class="block font-semibold">{t('purge.last_admin.title')}</span>{t('purge.last_admin.body')}</p>
			</div>
		{/if}

		<p class="text-sm">{@render rich(summary)}</p>

		{#if mode !== 'user'}
			<div class="grid gap-3 sm:grid-cols-2">
				{@render list(t('purge.del'), 'text-exp', dels, X, 'border-exp/40')}
				{@render list(t('purge.keep'), 'text-inc', keeps, Check, 'border-line')}
			</div>
			<p class="flex gap-2 rounded-lg bg-surface2 px-3 py-2 text-xs text-muted"><Info class="size-4 shrink-0" /><span>{mode === 'account' && account?.shared_with.length ? t('purge.note.shared', { names: people(account) }) : t('purge.note.bank')}</span></p>
		{:else if sharedAccounts.length}
			<div class="rounded-xl border border-amber-500/50 bg-amber-500/10 p-3 text-sm">
				<div class="flex gap-3"><TriangleAlert class="mt-0.5 size-5 shrink-0 text-amber-600 dark:text-amber-400" /><p class="font-semibold">{t('purge.shared.title', { n: n(sharedAccounts.length) })}</p></div>
				<ul class="ml-8 mt-2 space-y-1.5">
					{#each sharedAccounts as a (a.id)}
						<li class="flex justify-between gap-3"><span>{a.name} <span class="text-muted">· {t('purge.shared.with', { people: people(a), perm: perms(a) })}</span></span><span class="num shrink-0 text-muted">{t('purge.shared.mov', { n: n(a.movements) })}</span></li>
					{/each}
				</ul>
				<p class="ml-8 mt-2 text-xs text-muted">{t('purge.shared.note')}</p>
			</div>
		{/if}

		<div class="flex flex-col gap-3 rounded-xl bg-surface2 p-3 sm:flex-row sm:items-center">
			<div class="min-w-0 flex-1">
				<p class="text-sm font-semibold">{t('purge.backup.title')}</p>
				<p class="mt-0.5 text-xs text-muted">{t(mode === 'user' ? 'purge.backup.sub.user' : 'purge.backup.sub')}</p>
			</div>
			<button type="button" class="{btn} shrink-0 bg-surface" disabled={bz.is('go') || bz.is('backup')} aria-busy={bz.is('backup')} onclick={() => bz.run('backup', backup)}><Busy busy={bz.is('backup')} label={t('common.working')}><Download class="size-4" />{t('purge.backup.btn')}</Busy></button>
		</div>

		<div class="space-y-4">
			<div>
				{#if hasPassword}<label for="purge-pw" class="mb-1.5 block text-sm font-semibold">{t('purge.field.password')}</label>
				<input id="purge-pw" class={input} type="password" autocomplete="current-password" disabled={bz.is('go')} bind:value={password} />{:else}<ProviderReauth />{/if}
			</div>
			{#if totp}
				<div>
					<label for="purge-code" class="mb-1.5 block text-sm font-semibold">{t('purge.field.code')}</label>
					<input id="purge-code" class="{input} num tracking-widest" autocomplete="one-time-code" disabled={bz.is('go')} bind:value={code} />
					<p class="mt-1.5 text-xs text-muted">{t('purge.field.code.hint')}</p>
				</div>
			{/if}
			<div>
				<label for="purge-word" class="mb-1.5 block text-sm font-semibold">{@render rich(t(mode === 'account' ? 'purge.field.type.name' : 'purge.field.type', { name: word, word }))}</label>
				<input id="purge-word" class="{input} num tracking-wide" placeholder={word} autocomplete="off" disabled={bz.is('go')} bind:value={typed} />
			</div>
		</div>

		{#if error}<p role="alert" class="flex items-center gap-1.5 text-sm text-exp"><CircleAlert class="size-4 shrink-0" />{error}</p>{/if}
		<div class="flex flex-col-reverse gap-2 sm:flex-row sm:justify-end">
			<button type="button" class={btn} disabled={bz.is('go')} onclick={() => dialog.close()}>{t('common.cancel')}</button>
			<button class="{btn} border-transparent bg-[#be123c] text-white disabled:cursor-not-allowed disabled:opacity-40" disabled={!armed || bz.is('go')} aria-busy={bz.is('go')}>
				<Busy busy={bz.is('go')} label={t('purge.working')}>{#if mode === 'user'}<UserX class="size-4" />{:else}<Trash2 class="size-4" />{/if}{t(mode === 'user' ? 'purge.user.btn' : 'purge.mov.btn')}</Busy>
			</button>
		</div>
	</form>
</dialog>
