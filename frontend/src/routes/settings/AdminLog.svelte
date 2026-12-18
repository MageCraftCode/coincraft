<script lang="ts">
	import { ChevronDown, ChevronLeft, ChevronRight, FileSearch } from '@lucide/svelte';
	import { client, codeOf, ok, type Schemas } from '#lib/api.ts';
	import { errorText, i18n, t, type Key } from '#lib/i18n.svelte.ts';
	import Loader from '#lib/ui/Loader.svelte';

	let { users }: { users: Schemas['UserOut'][] } = $props();
	let user = $state(''),
		kind = $state(''),
		from = $state(''),
		to = $state(''),
		page = $state(1),
		data = $state<Schemas['AuditPage'] | null>(null),
		error = $state('');

	let seq = 0; // only the latest request may write: a slow older answer must not overwrite a newer filter
	async function load() {
		const my = ++seq;
		error = '';
		try {
			const res = await ok(client.GET('/admin/audit', { params: { query: { user: user || undefined, kind: kind || undefined, from: from || undefined, to: to || undefined, page } } }));
			if (my === seq) data = res;
		} catch (err) {
			if (my !== seq) return;
			data = null;
			if (codeOf(err) !== 'unauthorized') error = errorText(codeOf(err));
		}
	}
	// Any filter change goes back to page 1; the page buttons only move `page`.
	let filters = $derived(`${user}|${kind}|${from}|${to}`);
	let seen = '';
	$effect(() => {
		if (filters !== seen) {
			seen = filters;
			page = 1;
		}
		void page;
		void load();
	});

	const pages = $derived(data ? Math.max(1, Math.ceil(data.total / data.per_page)) : 1);
	const n = (v: number) => v.toLocaleString(i18n.lang);
	const WARN = new Set(['sign_in_failed', 'admin_user_disabled', 'admin_user_deleted', 'totp_disabled', 'totp_disabled_by_operator', 'purge_movements', 'purge_account', 'purge_user']);
	// A kind added by a newer server shows as its raw code instead of crashing the table.
	const KNOWN = new Set([
		'sign_in', 'sign_in_failed', 'sign_out',
		'oidc_account_created', 'oidc_linked', 'oidc_unlinked', 'oidc_deleted_identity_cleared',
		'password_changed', 'email_changed', 'totp_enabled', 'totp_disabled', 'totp_disabled_by_operator', 'recovery_regenerated', 'trusted_device_added', 'trusted_device_removed', 'token_created', 'token_revoked', 'purge_movements', 'purge_account', 'purge_user', 'admin_user_disabled', 'admin_user_enabled', 'admin_reset_link', 'admin_user_deleted', 'admin_accounts_transferred', 'admin_policy_changed', 'admin_invite_created', 'admin_invite_renewed', 'admin_invite_revoked', 'bank_import_connected', 'bank_import_disconnected', 'mcp_write', 'oauth_grant_created', 'oauth_grant_revoked'
	]);
	const label = (k: string) => (KNOWN.has(k) ? t(`ev.${k}` as Key) : k);

	type D = Record<string, unknown>;
	const str = (v: unknown) => (typeof v === 'string' ? v : '');
	function detail(r: Schemas['AuditRow']): string {
		const d = r.detail as D;
		switch (r.kind) {
			case 'sign_in':
				return [str(d.browser) && d.browser !== 'other' ? t('evd.browser', { browser: str(d.browser) }) : '', d.trusted_device === true ? t('evd.trusted') : ''].filter(Boolean).join(' · ');
			case 'sign_in_failed':
				return Object.hasOwn(d, 'reason') ? t(`evd.reason.${str(d.reason)}` as Key) : '';
			case 'password_changed':
				return t(d.via === 'reset' ? 'evd.via.reset' : 'evd.via.settings');
			case 'token_created':
				return t('evd.token', { name: str(d.name), scopes: (Array.isArray(d.scopes) ? d.scopes : []).map((s) => t(`scope.${String(s)}` as Key)).join(', '), days: String(d.days ?? '') });
			case 'token_revoked':
				return t('evd.token_revoked', { name: str(d.name) });
			case 'mcp_write':
				return t('evd.mcp', { tool: str(d.tool), id: str(d.id).slice(0, 8) });
			case 'totp_disabled_by_operator':
				return t('evd.operator');
			case 'purge_movements':
				return t('evd.purge_movements', { movements: n(Number(d.movements ?? 0)), accounts: n(Number(d.accounts ?? 0)) });
			case 'purge_account':
				return t('evd.purge_account', { movements: n(Number(d.movements ?? 0)), account: str(d.account) });
			case 'purge_user':
				return str(d.email);
			case 'admin_user_disabled':
			case 'admin_user_enabled':
			case 'admin_reset_link':
				return r.subject_email ?? '';
			case 'admin_user_deleted':
				return d.to ? t('evd.deleted_moved', { email: str(d.email), count: String(d.count ?? 0), to: str(d.to) }) : t('evd.deleted', { email: str(d.email) });
			case 'admin_accounts_transferred':
				return t(d.count === 1 ? 'evd.transferred1' : 'evd.transferred', { count: String(d.count ?? 0), from: str(d.from) || (r.subject_email ?? ''), to: str(d.to) });
			case 'admin_policy_changed':
				return t(d.require_2fa ? 'evd.policy_on' : 'evd.policy_off');
			case 'bank_import_connected':
				return t('evd.mailbox', { address: str(d.address) });
			default:
				return '';
		}
	}
	const who = (r: Schemas['AuditRow']) => r.actor_email ?? r.subject_email ?? '—';
	const tone = (r: Schemas['AuditRow']) => (WARN.has(r.kind) ? 'text-amber-600 dark:text-amber-400' : '');

	const field = 'min-h-11 w-full rounded-lg border border-line bg-surface2 px-3 text-[15px]';
	const WHAT: [Key, Key][] = [
		['log.what.access', 'log.what.access.d'],
		['log.what.account', 'log.what.account.d'],
		['log.what.2fa', 'log.what.2fa.d'],
		['log.what.tokens', 'log.what.tokens.d'],
		['log.what.data', 'log.what.data.d'],
		['log.what.admin', 'log.what.admin.d'],
		['log.what.import', 'log.what.import.d'],
		['log.what.mcp', 'log.what.mcp.d']
	];
</script>

{#snippet select(id: string, text: string, value: string, options: [string, string][], set: (v: string) => void)}
	<label for={id} class="flex min-w-0 flex-col gap-1 text-xs font-semibold text-muted">
		{text}
		<span class="relative">
			<select {id} class="{field} appearance-none pr-9 font-normal text-ink" {value} onchange={(e) => set(e.currentTarget.value)}>
				<option value="">{t('log.f.all')}</option>
				{#each options as [v, l] (v)}<option value={v}>{l}</option>{/each}
			</select>
			<ChevronDown class="pointer-events-none absolute right-3 top-1/2 size-4 -translate-y-1/2 text-muted" aria-hidden="true" />
		</span>
	</label>
{/snippet}

<section class="rounded-xl border border-line/60 bg-surface p-4 lg:p-6" aria-labelledby="log-title">
	<div class="flex items-start gap-3">
		<span class="grid size-10 shrink-0 place-items-center rounded-lg bg-surface2 text-acct"><FileSearch class="size-5" aria-hidden="true" /></span>
		<div class="min-w-0 flex-1">
			<h2 id="log-title" class="text-xl font-semibold">{t('log.title')}</h2>
			<p class="mt-1 text-sm text-muted">{t('log.sub')}</p>
		</div>
	</div>
	<div class="mt-4">
		<div class="grid grid-cols-2 gap-3 lg:grid-cols-4">
			{@render select('log-user', t('log.f.user'), user, users.map((u) => [u.id, u.email]), (v) => (user = v))}
			{@render select('log-kind', t('log.f.kind'), kind, (data?.kinds ?? []).map((k) => [k, label(k)]), (v) => (kind = v))}
			<label for="log-from" class="flex min-w-0 flex-col gap-1 text-xs font-semibold text-muted">{t('log.f.from')}<input id="log-from" type="date" class="{field} font-normal text-ink" bind:value={from} /></label>
			<label for="log-to" class="flex min-w-0 flex-col gap-1 text-xs font-semibold text-muted">{t('log.f.to')}<input id="log-to" type="date" class="{field} font-normal text-ink" bind:value={to} /></label>
		</div>
		{#if error}<p role="alert" class="mt-4 text-exp">{error}</p>{/if}
		{#if !data && !error}<div class="mt-4"><Loader label={t('common.loading')} /></div>{/if}
		{#if data}
			{#if !data.items.length}<p class="mt-4 text-sm text-muted">{t('log.empty')}</p>{/if}
			<div class="mt-4 hidden overflow-x-auto lg:block">
				<table class="w-full text-sm">
					<thead class="text-left text-xs uppercase tracking-wide text-muted">
						<tr><th class="pb-2 font-semibold">{t('log.col.at')}</th><th class="pb-2 font-semibold">{t('log.col.user')}</th><th class="pb-2 font-semibold">{t('log.col.event')}</th><th class="pb-2 font-semibold">{t('log.col.ip')}</th><th class="pb-2 font-semibold">{t('log.col.detail')}</th></tr>
					</thead>
					<tbody class="divide-y divide-line">
						{#each data.items as r (r.id)}
							<tr class="align-top">
								<td class="num whitespace-nowrap py-2.5 pr-3">{r.at}</td>
								<td class="whitespace-nowrap py-2.5 pr-3">{who(r)}</td>
								<td class="py-2.5 pr-3 font-semibold {tone(r)}">{label(r.kind)}</td>
								<td class="num whitespace-nowrap py-2.5 pr-3">{r.ip ?? '—'}</td>
								<td class="py-2.5 text-muted">{detail(r)}</td>
							</tr>
						{/each}
					</tbody>
				</table>
			</div>
			<ul class="mt-4 divide-y divide-line lg:hidden">
				{#each data.items as r (r.id)}
					<li class="py-3">
						<div class="flex justify-between gap-2"><span class="text-sm font-semibold {tone(r)}">{label(r.kind)}</span><span class="num whitespace-nowrap text-xs text-muted">{r.at}</span></div>
						<p class="mt-0.5 break-all text-sm">{who(r)}</p>
						{#if detail(r)}<p class="mt-0.5 text-xs text-muted">{detail(r)}</p>{/if}
						{#if r.ip}<p class="num text-xs text-muted">{t('log.ip', { ip: r.ip })}</p>{/if}
					</li>
				{/each}
			</ul>
			<div class="mt-4 flex items-center justify-between gap-3 border-t border-line pt-3 text-sm">
				<span class="num text-muted">{t('log.range', { from: n(data.total ? (data.page - 1) * data.per_page + 1 : 0), to: n(Math.min(data.total, data.page * data.per_page)), total: n(data.total) })}</span>
				<div class="flex items-center gap-1">
					<button type="button" class="grid size-11 place-items-center rounded-lg border border-line text-muted disabled:opacity-40" aria-label={t('log.prev')} disabled={page <= 1} onclick={() => (page -= 1)}><ChevronLeft class="size-5" /></button>
					<span class="num px-2">{t('log.page', { page: n(page), pages: n(pages) })}</span>
					<button type="button" class="grid size-11 place-items-center rounded-lg border border-line disabled:opacity-40" aria-label={t('log.next')} disabled={page >= pages} onclick={() => (page += 1)}><ChevronRight class="size-5" /></button>
				</div>
			</div>
		{/if}
	</div>
</section>

<section class="mt-4 rounded-xl border border-line/60 bg-surface p-4 lg:p-6" aria-labelledby="what-title">
	<h2 id="what-title" class="text-lg font-semibold">{t('log.what.title')}</h2>
	<p class="mt-1 text-sm text-muted">{t('log.what.sub')}</p>
	<dl class="mt-3 grid gap-x-4 gap-y-2 text-sm sm:grid-cols-[8rem_1fr]">
		{#each WHAT as [a, b] (a)}<dt class="font-semibold">{t(a)}</dt><dd class="text-muted">{t(b)}</dd>{/each}
	</dl>
</section>
