<script lang="ts">
	import { ArrowLeftRight, Ban, CircleCheck, KeyRound, Trash2, Users } from '@lucide/svelte';
	import { client, codeOf, ok, type Schemas } from '#lib/api.ts';
	import { errorText, t } from '#lib/i18n.svelte.ts';
	import Busy from '#lib/ui/Busy.svelte';
	import { busyKey } from '#lib/busy.svelte.ts';
	import AdminUserDialog from './AdminUserDialog.svelte';

	let { users, me, totp, onchange }: { users: Schemas['UserOut'][]; me: Schemas['MeOut']; totp: boolean; onchange: () => Promise<void> } = $props();
	const bz = busyKey();
	let error = $state(''),
		notice = $state(''),
		resetLink = $state<{ email: string; url: string } | null>(null),
		open = $state<{ mode: 'delete' | 'transfer'; user: Schemas['UserOut']; counts: Schemas['PurgeCounts'] } | null>(null);

	async function run(f: () => Promise<unknown>) {
		error = notice = '';
		try {
			await f();
			await onchange();
		} catch (err) {
			if (codeOf(err) !== 'unauthorized') error = errorText(codeOf(err));
		}
	}
	const createReset = (u: Schemas['UserOut']) => run(async () => (resetLink = { email: u.email, url: `${location.origin}/reset#${(await ok(client.POST('/admin/users/{id}/reset-link', { params: { path: { id: u.id } } }))).token}` }));
	const toggle = (u: Schemas['UserOut']) => run(() => (u.disabled ? client.POST('/admin/users/{id}/enable', { params: { path: { id: u.id } } }) : client.POST('/admin/users/{id}/disable', { params: { path: { id: u.id } } })));
	const show = (mode: 'delete' | 'transfer', user: Schemas['UserOut']) =>
		run(async () => (open = { mode, user, counts: await ok(client.GET('/admin/users/{id}/purge-preview', { params: { path: { id: user.id } } })) }));

	const badge = (tone: string) => `inline-flex items-center rounded-full px-2 py-0.5 text-xs font-semibold ${tone}`;
	const OK = 'bg-inc/15 text-inc',
		OFF = 'bg-surface2 text-muted',
		WARN = 'bg-amber-500/15 text-amber-600 dark:text-amber-400',
		ADM = 'bg-acc/15 text-acct';
	const sm = 'inline-flex min-h-11 items-center justify-center gap-1.5 whitespace-nowrap rounded-lg border px-3 text-xs font-semibold lg:min-h-9';
</script>

{#snippet actions(u: Schemas['UserOut'])}
	<button class="{sm} border-line" aria-label={t('settings.users.reset_named', { email: u.email })} aria-busy={bz.is('reset' + u.id)} disabled={bz.is('reset' + u.id)} onclick={() => bz.run('reset' + u.id, () => createReset(u))}><Busy busy={bz.is('reset' + u.id)} label={t('common.working')}><KeyRound class="size-4" aria-hidden="true" />{t('settings.users.reset')}</Busy></button>
	<button class="{sm} border-line" aria-label={t('au.transfer_named', { email: u.email })} onclick={() => show('transfer', u)}><ArrowLeftRight class="size-4" aria-hidden="true" />{t('au.act.transfer')}</button>
	<button class="{sm} border-line" aria-label={t(u.disabled ? 'settings.users.enable_named' : 'settings.users.disable_named', { email: u.email })} onclick={() => toggle(u)}>{#if u.disabled}<CircleCheck class="size-4" aria-hidden="true" />{t('settings.users.enable')}{:else}<Ban class="size-4" aria-hidden="true" />{t('settings.users.disable')}{/if}</button>
	<button class="{sm} border-exp text-exp" aria-label={t('au.delete_named', { email: u.email })} onclick={() => show('delete', u)}><Trash2 class="size-4" aria-hidden="true" />{t('au.act.delete')}</button>
{/snippet}

{#snippet who(u: Schemas['UserOut'])}<span class="block font-semibold">{u.name}{#if u.id === me.id}{' '}<span class="font-normal text-muted">{t('au.you')}</span>{/if}</span>{/snippet}

<section class="rounded-xl border border-line/60 bg-surface p-4 lg:p-6" aria-labelledby="users-title">
	<div class="flex items-start gap-3">
		<span class="grid size-10 shrink-0 place-items-center rounded-lg bg-surface2 text-acct"><Users class="size-5" aria-hidden="true" /></span>
		<div class="min-w-0 flex-1">
			<h2 id="users-title" class="text-xl font-semibold">{t('au.title')}</h2>
			<p class="mt-1 text-sm text-muted">{t('au.sub')}</p>
		</div>
	</div>
	{#if error}<p role="alert" class="mt-3 text-exp">{error}</p>{/if}
	{#if notice}<p role="status" class="mt-3 text-sm font-semibold text-inc">{notice}</p>{/if}
	<div class="mt-4">
		<div class="hidden overflow-x-auto lg:block">
			<table class="w-full text-sm">
				<thead class="text-left text-xs uppercase tracking-wide text-muted">
					<tr><th class="pb-2 font-semibold">{t('au.col.user')}</th><th class="pb-2 font-semibold">{t('au.col.role')}</th><th class="pb-2 font-semibold">{t('au.col.2fa')}</th><th class="pb-2 font-semibold">{t('au.col.last')}</th><th class="pb-2 font-semibold">{t('au.col.status')}</th></tr>
				</thead>
				<tbody>
					{#each users as u (u.id)}
						<tr class="border-t border-line align-top">
							<td class="min-w-[13rem] pb-1 pr-3 pt-3">{@render who(u)}<span class="break-all text-xs text-muted">{u.email}</span></td>
							<td class="pb-1 pr-3 pt-3">{#if u.is_admin}<span class={badge(ADM)}>{t('au.role.admin')}</span>{:else}{t('au.role.user')}{/if}</td>
							<td class="pb-1 pr-3 pt-3"><span class={badge(u.totp_enabled ? OK : OFF)}>{t(u.totp_enabled ? 'au.2fa.on' : 'au.2fa.off')}</span></td>
							<td class="num whitespace-nowrap pb-1 pr-3 pt-3">{u.last_login ?? '—'}</td>
							<td class="pb-1 pt-3"><span class={badge(u.disabled ? WARN : OK)}>{t(u.disabled ? 'au.status.disabled' : 'au.status.active')}</span></td>
						</tr>
						<tr><td colspan="5" class="pb-3"><div class="flex flex-wrap gap-1.5">{#if u.id === me.id}<span class="text-xs text-muted">{t('au.self')}</span>{:else}{@render actions(u)}{/if}</div></td></tr>
					{/each}
				</tbody>
			</table>
		</div>
		<ul class="divide-y divide-line lg:hidden">
			{#each users as u (u.id)}
				<li class="py-4 first:pt-0">
					<div class="flex items-start justify-between gap-2">
						<div class="min-w-0"><p>{@render who(u)}</p><p class="break-all text-xs text-muted">{u.email}</p></div>
						<span class={badge(u.disabled ? WARN : OK)}>{t(u.disabled ? 'au.status.disabled' : 'au.status.active')}</span>
					</div>
					<dl class="mt-2 grid grid-cols-[auto_1fr] gap-x-4 gap-y-1 text-sm">
						<dt class="text-muted">{t('au.col.role')}</dt><dd>{#if u.is_admin}<span class={badge(ADM)}>{t('au.role.admin')}</span>{:else}{t('au.role.user')}{/if}</dd>
						<dt class="text-muted">{t('au.col.2fa')}</dt><dd><span class={badge(u.totp_enabled ? OK : OFF)}>{t(u.totp_enabled ? 'au.2fa.on' : 'au.2fa.off')}</span></dd>
						<dt class="text-muted">{t('au.col.last')}</dt><dd class="num">{u.last_login ?? '—'}</dd>
					</dl>
					<div class="mt-3 grid grid-cols-2 gap-2">{#if u.id === me.id}<span class="col-span-2 text-xs text-muted">{t('au.self')}</span>{:else}{@render actions(u)}{/if}</div>
				</li>
			{/each}
		</ul>
	</div>
	{#if resetLink}<p class="mt-3 break-all text-sm">{t('settings.users.reset_send', { email: resetLink.email })} <code data-testid="reset-link">{resetLink.url}</code></p>{/if}
</section>

{#if open}
	<AdminUserDialog hasPassword={me.has_password} mode={open.mode} user={open.user} counts={open.counts} others={users.filter((o) => !o.disabled && o.id !== open!.user.id)} {totp} ondone={(m) => ((notice = m), void onchange())} onclose={() => (open = null)} />
{/if}
