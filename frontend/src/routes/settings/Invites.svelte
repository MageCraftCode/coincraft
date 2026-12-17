<script lang="ts">
	import { Calendar, Check, CircleAlert, CircleCheck, CircleDot, Copy, Info, MailPlus, RefreshCw, TimerOff, Trash2, TriangleAlert, UserCheck } from '@lucide/svelte';
	import { client, codeOf, ok, type Schemas } from '#lib/api.ts';
	import { busyKey } from '#lib/busy.svelte.ts';
	import { errorText, t } from '#lib/i18n.svelte.ts';
	import Busy from '#lib/ui/Busy.svelte';
	import TokenDialog from './TokenDialog.svelte';

	type Row = Schemas['InviteRow'];
	// The list never carries a link (tokens are stored only as a hash): the one link on screen is the last one created or renewed.
	let { invites, onchange }: { invites: Row[]; onchange: () => Promise<unknown> } = $props();
	const bz = busyKey();
	let fresh = $state<{ key: string; link: string; expires: string } | null>(null),
		copied = $state(''),
		manual = $state(false),
		rowError = $state<Record<string, string>>({}),
		revoking = $state<Row | null>(null),
		revokeError = $state(''),
		notice = $state('');
	const NEW = 'new';
	const sm = 'inline-flex min-h-11 items-center justify-center gap-1.5 whitespace-nowrap rounded-lg border px-3 text-sm font-semibold';
	const STATUS = {
		open: { label: 'inv.open', icon: CircleDot, tone: 'border border-inc/60 bg-surface text-ink', ic: 'text-inc' },
		expired: { label: 'inv.expired', icon: TimerOff, tone: 'border border-warn/70 bg-surface text-ink', ic: 'text-warn' },
		used: { label: 'inv.used', icon: UserCheck, tone: 'bg-surface2 text-ink', ic: 'text-muted' }
	} as const;
	const statusOf = (r: Row) => (r.used ? 'used' : r.expired ? 'expired' : 'open');
	const linkOf = (token: string) => `${location.origin}/invite#${token}`;

	async function copy(key: string) {
		manual = false;
		const text = fresh!.link;
		let done = false;
		try {
			await navigator.clipboard.writeText(text);
			done = true;
		} catch {
			// No clipboard API (plain http off localhost): fall back to a hidden textarea, then to select-all.
			const ta = Object.assign(document.createElement('textarea'), { value: text });
			document.body.append(ta);
			ta.select();
			done = document.execCommand('copy');
			ta.remove();
		}
		if (done) return void (copied = key);
		manual = true;
		const el = document.getElementById(`invite-link-${key}`);
		if (el) getSelection()?.selectAllChildren(el);
	}
	const show = (key: string, r: { token: string; expires: string }) => {
		fresh = { key, link: linkOf(r.token), expires: r.expires };
		copied = '';
		manual = false;
	};
	const create = () =>
		bz.run(NEW, async () => {
			rowError = {};
			notice = '';
			try {
				show(NEW, await ok(client.POST('/admin/invites')));
				await onchange();
			} catch (err) {
				if (codeOf(err) !== 'unauthorized') rowError = { [NEW]: errorText(codeOf(err)) };
			}
		});
	// 404 = accepted or revoked meanwhile: refresh the list and say so, instead of blaming the connection.
	const gone = (err: unknown) => codeOf(err) === 'not_found';
	async function renew(r: Row) {
		rowError = {};
		notice = '';
		let res;
		try {
			res = await bz.run(r.id, () => ok(client.POST('/admin/invites/{id}/renew', { params: { path: { id: r.id } } })));
		} catch (err) {
			if (gone(err)) {
				notice = t('inv.gone');
				void onchange();
			} else if (codeOf(err) !== 'unauthorized') rowError = { [r.id]: t('inv.err_renew', { date: r.created }) };
			return;
		}
		// The link shows as soon as the response is in; the list reload must not hold the button busy.
		show(r.id, res);
		void onchange();
	}
	const revoke = (r: Row) =>
		bz.run('revoke', async () => {
			revokeError = '';
			notice = '';
			try {
				await ok(client.DELETE('/admin/invites/{id}', { params: { path: { id: r.id } } }));
				if (fresh?.key === r.id) fresh = null;
				revoking = null;
				await onchange();
			} catch (err) {
				if (codeOf(err) === 'unauthorized') return;
				if (gone(err)) {
					revoking = null;
					notice = t('inv.gone');
					await onchange();
				} else revokeError = t('inv.err_revoke');
			}
		});
</script>

{#snippet linkPanel(key: string, title: string, notes: 'created' | 'renewed', date: string)}
	{#if fresh && fresh.key === key}
		<div class="mt-3 rounded-xl border border-inc/60 bg-inc/10 p-3">
			<p class="flex items-center gap-2 text-sm font-semibold"><CircleCheck class="size-5 shrink-0 text-inc" aria-hidden="true" />{title}</p>
			<div class="mt-2 flex flex-col gap-2 sm:flex-row sm:items-stretch">
				<code id="invite-link-{key}" data-testid="invite-link" class="min-w-0 flex-1 select-all break-all rounded-lg bg-surface2 px-3 py-2 text-sm">{fresh.link}</code>
				<button type="button" onclick={() => copy(key)} aria-label={date ? t('inv.copy_aria', { date }) : undefined} class="{sm} sm:w-36 {copied === key ? 'border-inc' : 'border-line'} bg-surface">
					{#if copied === key}<Check class="size-4 text-inc" aria-hidden="true" />{t('inv.copied')}{:else}<Copy class="size-4" aria-hidden="true" />{t('inv.copy')}{/if}
				</button>
			</div>
			<p role="status" class="text-sm font-semibold {copied === key || manual ? 'mt-2' : ''}">{manual ? t('inv.manual') : copied === key ? t('inv.copied_status') : ''}</p>
			{#if notes === 'created'}
				<p class="mt-1 flex items-start gap-2 text-sm"><Info class="mt-0.5 size-4 shrink-0 text-acct" aria-hidden="true" />{t('inv.cannot_show')}</p>
			{:else}
				<p class="mt-1 flex items-start gap-2 text-sm"><TriangleAlert class="mt-0.5 size-4 shrink-0 text-warn" aria-hidden="true" /><strong>{t('inv.old_dead')}</strong></p>
				<p class="mt-1 flex items-start gap-2 text-sm"><Calendar class="mt-0.5 size-4 shrink-0 text-muted" aria-hidden="true" />{t('inv.valid_until', { date: fresh.expires })}</p>
			{/if}
		</div>
	{/if}
{/snippet}

<section class="flex flex-col" aria-labelledby="inv-title">
	<h2 id="inv-title" class="font-semibold">{t('settings.invites')}</h2>
	<p class="mt-1 text-sm text-muted">{t('inv.intro')}</p>
	<button class="mt-3 min-h-11 self-start rounded-lg border border-line px-4" aria-busy={bz.is(NEW)} disabled={bz.is(NEW)} onclick={create}><Busy busy={bz.is(NEW)} label={t('common.working')}>{t('settings.invites.create')}</Busy></button>
	{#if notice}<p role="status" class="mt-2 flex items-start gap-2 text-sm font-semibold"><Info class="mt-0.5 size-4 shrink-0 text-acct" aria-hidden="true" />{notice}</p>{/if}
	{#if rowError[NEW]}<p role="alert" class="mt-2 text-sm text-exp">{rowError[NEW]}</p>{/if}
	{@render linkPanel(NEW, t('inv.created'), 'created', '')}
	{#if !invites.length}
		<div class="mt-3 flex flex-col items-center gap-2 rounded-xl border border-dashed border-line px-4 py-8 text-center">
			<MailPlus class="size-8 text-muted" aria-hidden="true" />
			<p class="font-semibold">{t('inv.empty')}</p>
			<p class="max-w-sm text-sm text-muted">{t('inv.empty_hint')}</p>
		</div>
	{:else}
		<ul class="mt-3 divide-y divide-line overflow-hidden rounded-xl border border-line/60 bg-surface" aria-label={t('inv.list')}>
			{#each invites as r (r.id)}
				{@const st = STATUS[statusOf(r)]}
				{@const busy = bz.is(r.id)}
				<li class="p-4" data-invite={r.id}>
					<div class="flex flex-col gap-3 lg:flex-row lg:items-center lg:justify-between">
						<div class="min-w-0">
							<p class="flex flex-wrap items-center gap-2">
								<span class="font-semibold">{t('inv.title', { date: r.created.slice(0, 8) })}</span>
								<span class="inline-flex items-center gap-1 rounded-full px-2 py-0.5 text-xs font-semibold {st.tone}"><st.icon class="size-3.5 {st.ic}" aria-hidden="true" />{t(st.label)}</span>
							</p>
							<p class="mt-1 text-sm text-muted">{t('inv.meta', { created: r.created, label: t(r.used ? 'inv.expired_was' : r.expired ? 'inv.expired_on' : 'inv.expires'), expires: r.expires })}{r.created_by ? ` · ${t('inv.by', { name: r.created_by })}` : ''}</p>
						</div>
						{#if !r.used}
							<div class="grid grid-cols-2 gap-2 lg:flex lg:shrink-0">
								<button type="button" class="{sm} border-line bg-surface" aria-label={t('inv.renew_aria', { date: r.created })} aria-busy={busy} disabled={busy} onclick={() => renew(r)}>
									<Busy {busy} label={t('common.working')}><RefreshCw class="size-4" aria-hidden="true" />{t('inv.renew')}</Busy>
								</button>
								<button type="button" class="{sm} border-exp text-exp" aria-label={t('inv.revoke_aria', { date: r.created })} disabled={busy} onclick={() => ((revokeError = ''), (revoking = r))}><Trash2 class="size-4" aria-hidden="true" />{t('inv.revoke')}</button>
							</div>
						{/if}
					</div>
					{#if rowError[r.id]}
						<div role="alert" class="mt-3 flex flex-col gap-2 rounded-xl border border-exp bg-exp/10 p-3 sm:flex-row sm:items-center sm:justify-between">
							<p class="flex items-start gap-2 text-sm"><CircleAlert class="mt-0.5 size-4 shrink-0 text-exp" aria-hidden="true" />{rowError[r.id]}</p>
							<button type="button" class="{sm} border-line bg-surface" onclick={() => renew(r)}>{t('inv.retry')}</button>
						</div>
					{/if}
					{@render linkPanel(r.id, t('inv.renewed'), 'renewed', r.created)}
				</li>
			{/each}
		</ul>
	{/if}
</section>

{#if revoking}
	{@const r = revoking}
	<TokenDialog title={t('inv.revoke_title', { date: r.created })} icon={TriangleAlert} tone="bg-exp/10 text-exp" onrequestclose={() => (revoking = null)}>
		<p class="text-sm">{t('inv.revoke_body')}</p>
		{#if revokeError}<p role="alert" class="flex items-start gap-2 text-sm text-exp"><CircleAlert class="mt-0.5 size-4 shrink-0" aria-hidden="true" />{revokeError}</p>{/if}
		<div class="rounded-lg bg-surface2 px-3 py-2 text-sm">
			<p>{t('inv.meta', { created: r.created, label: t(r.expired ? 'inv.expired_on' : 'inv.expires'), expires: r.expires })}</p>
			<p class="mt-0.5 text-muted">{t('inv.revoke_log')}</p>
		</div>
		{#snippet actions()}
			<button type="button" class="{sm} border-line" onclick={() => (revoking = null)}>{t('common.cancel')}</button>
			<button type="button" class="{sm} border-transparent bg-expf text-white" aria-busy={bz.is('revoke')} disabled={bz.is('revoke')} onclick={() => revoke(r)}><Busy busy={bz.is('revoke')} label={t('common.working')}><Trash2 class="size-4" aria-hidden="true" />{revokeError ? t('inv.retry') : t('inv.revoke_go')}</Busy></button>
		{/snippet}
	</TokenDialog>
{/if}
