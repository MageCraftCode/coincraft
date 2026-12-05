<script lang="ts">
	import { CircleAlert, CircleCheck, FileSearch, ShieldCheck, Users } from '@lucide/svelte';
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import AdminLog from './AdminLog.svelte';
	import AdminPolicy from './AdminPolicy.svelte';
	import AdminUsers from './AdminUsers.svelte';
	import { client, codeOf, ok, type Schemas } from '#lib/api.ts';
	import { localInputNow } from '#lib/date.ts';
	import { errorText, t, type Key } from '#lib/i18n.svelte.ts';
	import SecretField from '#lib/SecretField.svelte';
	import Loader from '#lib/ui/Loader.svelte';
	import Busy from '#lib/ui/Busy.svelte';
	import { busyKey } from '#lib/busy.svelte.ts';

	let { me }: { me: Schemas['MeOut'] } = $props();
	const bz = busyKey();
	const SUBS = [
		['users', 'admin.sub.users', Users],
		['policy', 'admin.sub.policy', ShieldCheck],
		['log', 'admin.sub.log', FileSearch]
	] as const;
	const sub = $derived(SUBS.find(([k]) => k === page.url.searchParams.get('sub'))?.[0] ?? 'users');
	const pickSub = (k: string) => goto(`?tab=admin&sub=${k}`, { replace: true, reset: false });
	let invites = $state<Schemas['InviteRow'][]>([]),
		users = $state<Schemas['UserOut'][]>([]),
		settings = $state<Schemas['AdminSettings'] | null>(null),
		fx = $state<Schemas['FxStatus'] | null>(null),
		diag = $state<Schemas['Diagnostics'] | null>(null),
		mcp = $state<Schemas['McpSetting'] | null>(null),
		error = $state(''),
		inviteLink = $state(''),
		fxMsg = $state(''),
		fxError = $state('');
	// svelte-ignore state_referenced_locally
	let fxKind = $state<'bccr' | 'json' | 'manual'>('bccr'),
		fxUrl = $state('https://apim.bccr.fi.cr/SDDE/api/Bccr.Ge.SDDE.Publico.Indicadores.API'),
		fxDateFormat = $state('%Y-%m-%d'),
		fxAuth = $state<'none' | 'bearer' | 'header'>('none'),
		fxAuthHeader = $state(''),
		fxItemsPath = $state(''),
		fxDateField = $state('date'),
		fxBuyField = $state('buy'),
		fxSellField = $state('sell'),
		rateDay = $state(localInputNow(me.timezone).slice(0, 10)),
		rateCurrency = $state<'USD' | 'EUR'>('USD'),
		rateBuy = $state(''),
		rateSell = $state('');

	// Asistente IA: the shared endpoint and every saved bank pattern.
	let endpoint = $state<Schemas['EndpointOut'] | null>(null),
		patterns = $state<Schemas['PatternOut'][]>([]),
		epUrl = $state(''),
		epModel = $state(''),
		epKey = $state(''),
		epClearKey = $state(false),
		epTest = $state<Schemas['LlmTestOut'] | null>(null),
		epMsg = $state(''),
		epError = $state('');
	async function load() {
		[invites, users, settings, fx, endpoint, patterns, diag, mcp] = await Promise.all([ok(client.GET('/admin/invites')), ok(client.GET('/admin/users')), ok(client.GET('/admin/settings')), ok(client.GET('/admin/fx')), ok(client.GET('/admin/llm-endpoint')), ok(client.GET('/bank-import/patterns')), ok(client.GET('/admin/diagnostics')), ok(client.GET('/admin/mcp'))]);
		patterns = patterns.filter((p) => !p.exact_subject);
		setFxForm(fx.source);
		epUrl = endpoint.base_url ?? '';
		epModel = endpoint.model ?? '';
	}
	async function epAction(f: () => Promise<unknown>) {
		epError = epMsg = '';
		try {
			await f();
			await load();
		} catch (err) {
			epError = errorText(codeOf(err));
		}
	}
	const saveEndpoint = (e: SubmitEvent) => {
		e.preventDefault();
		return epAction(async () => {
			endpoint = await ok(client.PUT('/admin/llm-endpoint', { body: { base_url: epUrl, model: epModel, ...(epKey ? { key: epKey } : {}), clear_key: epClearKey } }));
			epKey = '';
			epClearKey = false;
			epTest = null;
			epMsg = t('ai.saved');
		});
	};
	const testEndpoint = () =>
		epAction(async () => {
			epTest = await ok(client.POST('/admin/llm-endpoint/test'));
		});
	const removeEndpoint = () =>
		epAction(async () => {
			await ok(client.DELETE('/admin/llm-endpoint'));
			epTest = null;
		});
	const patch = (p: Schemas['PatternOut'], body: Schemas['PatternPatch']) => run(() => ok(client.PATCH('/bank-import/patterns/{id}', { params: { path: { id: p.id } }, body })));
	// A shared pattern serves every user: deleting it needs a second thought.
	const dropPattern = (p: Schemas['PatternOut']) => (p.shared && !confirm(t('pat.delete_confirm', { domain: p.domain })) ? undefined : run(() => ok(client.DELETE('/bank-import/patterns/{id}', { params: { path: { id: p.id } } }))));
	const field = 'min-h-11 rounded-lg border border-line bg-surface2 px-3';
	const small = 'min-h-11 rounded-lg border border-line px-3 text-sm';
	function setFxForm(source: Schemas['FxSource']) {
		fxKind = source.kind;
		if (source.kind === 'manual') return;
		fxUrl = source.url;
		if (source.kind === 'json') {
			fxDateFormat = source.date_format;
			fxAuth = source.auth;
			fxAuthHeader = source.auth_header ?? '';
			fxItemsPath = source.items_path;
			fxDateField = source.date_field;
			fxBuyField = source.buy_field;
			fxSellField = source.sell_field ?? '';
		}
	}
	/** Runs an action and reloads; any failure lands in the alert (401 already went to /login). */
	async function run(f: () => Promise<unknown>) {
		error = '';
		try {
			await f();
			await load();
		} catch (err) {
			if (codeOf(err) !== 'unauthorized') error = errorText(codeOf(err));
		}
	}
	$effect(() => {
		void run(async () => {});
	});
	const createInvite = () => run(async () => (inviteLink = `${location.origin}/invite#${(await ok(client.POST('/admin/invites'))).token}`));
	async function fxAction(action: () => Promise<string>) {
		fxError = fxMsg = '';
		try {
			fxMsg = await action();
			fx = await ok(client.GET('/admin/fx'));
		} catch (err) {
			fxError = errorText(codeOf(err));
		}
	}
	function saveFxSource(event: SubmitEvent) {
		event.preventDefault();
		return fxAction(async () => {
			const source: Schemas['FxSource'] = fxKind === 'manual' ? { kind: 'manual' } : fxKind === 'bccr' ? { kind: 'bccr', url: fxUrl } : { kind: 'json', url: fxUrl, date_format: fxDateFormat, auth: fxAuth, ...(fxAuthHeader ? { auth_header: fxAuthHeader } : {}), items_path: fxItemsPath, date_field: fxDateField, buy_field: fxBuyField, ...(fxSellField ? { sell_field: fxSellField } : {}) };
			fx = await ok(client.PUT('/admin/fx/source', { body: source }));
			return t('common.save');
		});
	}
	function saveRate(event: SubmitEvent) {
		event.preventDefault();
		return fxAction(async () => {
			await ok(client.PUT('/admin/fx/rates/{day}', { params: { path: { day: rateDay } }, body: { currency: rateCurrency, buy: rateBuy, ...(rateSell ? { sell: rateSell } : {}) } }));
			return t('common.save');
		});
	}
	const fetchFx = () => fxAction(async () => t('fx.fetched', { n: String((await ok(client.POST('/admin/fx/fetch'))).fetched) }));
</script>

<div class="flex flex-col gap-4">
	<div role="tablist" aria-label={t('admin.sub.nav')} class="-mb-0 flex gap-1 overflow-x-auto border-b border-line">
		{#each SUBS as [k, label, Icon] (k)}
			<button role="tab" type="button" id="subtab-{k}" aria-selected={sub === k} aria-controls="subpanel-{k}" class="inline-flex min-h-11 shrink-0 items-center gap-2 whitespace-nowrap border-b-2 px-3 text-sm {sub === k ? 'border-acc font-semibold' : 'border-transparent text-muted'}" onclick={() => pickSub(k)}><Icon class="size-4" aria-hidden="true" />{t(label)}</button>
		{/each}
	</div>
	{#if error}<p role="alert" class="text-exp">{error}</p>{/if}
	{#if sub === 'log'}
		<div role="tabpanel" id="subpanel-log" aria-labelledby="subtab-log"><AdminLog {users} /></div>
	{:else if sub === 'policy'}
		<div role="tabpanel" id="subpanel-policy" aria-labelledby="subtab-policy"><AdminPolicy hasPassword={me.has_password} totp={me.totp_enabled} /></div>
	{:else if !settings && !error}<Loader size="lg" label={t('common.loading')} />{:else}
	<div role="tabpanel" id="subpanel-users" aria-labelledby="subtab-users" class="flex flex-col gap-4">
	<AdminUsers {users} {me} totp={me.totp_enabled} onchange={() => run(async () => {})} />
	<div class="flex flex-col gap-2">
		<h2 class="font-semibold">{t('settings.invites')}</h2>
		<button class="self-start min-h-11 rounded-lg border border-line px-4" aria-busy={bz.is('invite')} disabled={bz.is('invite')} onclick={() => bz.run('invite', createInvite)}><Busy busy={bz.is('invite')} label={t('common.working')}>{t('settings.invites.create')}</Busy></button>
		{#if inviteLink}<p class="text-sm break-all">{t('settings.invites.send')} <code data-testid="invite-link">{inviteLink}</code></p>{/if}
		<ul>
			{#each invites as i (i.id)}<li class="border-b border-line py-2">{t('settings.invites.row', { created: i.created, expires: i.expires, state: i.used ? t('settings.invites.used') : t('settings.invites.open') })}</li>{/each}
		</ul>
	</div>
	<SecretField label={t('secret.fx_token')} kind="fx_token" updated={settings?.fx_token.updated ?? null} onchange={() => run(async () => {})} />
	<section class="flex flex-col gap-4 border-t border-line pt-4" aria-labelledby="fx-title">
		<h2 id="fx-title" class="font-semibold">{t('fx.title')}</h2>
		<form onsubmit={(e) => bz.run('fxsrc', () => saveFxSource(e))} class="flex flex-col gap-2">
			<label class="flex flex-col">{t('fx.source')}<select class="min-h-11 rounded-lg border border-line bg-surface2 px-3" bind:value={fxKind}><option value="bccr">{t('fx.source.bccr')}</option><option value="json">{t('fx.source.json')}</option><option value="manual">{t('fx.source.manual')}</option></select></label>
			{#if fxKind !== 'manual'}<label class="flex flex-col">{t('fx.url')}<input class="min-h-11 rounded-lg border border-line bg-surface2 px-3" type="url" required bind:value={fxUrl} /></label>{/if}
			{#if fxKind === 'json'}
				<label class="flex flex-col">{t('fx.date_format')}<input class="min-h-11 rounded-lg border border-line bg-surface2 px-3" required bind:value={fxDateFormat} /></label>
				<label class="flex flex-col">{t('fx.auth')}<select class="min-h-11 rounded-lg border border-line bg-surface2 px-3" bind:value={fxAuth}><option value="none">{t('fx.auth.none')}</option><option value="bearer">{t('fx.auth.bearer')}</option><option value="header">{t('fx.auth.header')}</option></select></label>
				{#if fxAuth === 'header'}<label class="flex flex-col">{t('fx.auth_header')}<input class="min-h-11 rounded-lg border border-line bg-surface2 px-3" required bind:value={fxAuthHeader} /></label>{/if}
				<label class="flex flex-col">{t('fx.items_path')}<input class="min-h-11 rounded-lg border border-line bg-surface2 px-3" bind:value={fxItemsPath} /></label>
				<label class="flex flex-col">{t('fx.date_field')}<input class="min-h-11 rounded-lg border border-line bg-surface2 px-3" required bind:value={fxDateField} /></label>
				<label class="flex flex-col">{t('fx.buy_field')}<input class="min-h-11 rounded-lg border border-line bg-surface2 px-3" required bind:value={fxBuyField} /></label>
				<label class="flex flex-col">{t('fx.sell_field')}<input class="min-h-11 rounded-lg border border-line bg-surface2 px-3" bind:value={fxSellField} /></label>
			{/if}
			<button class="self-start min-h-11 rounded-lg border border-line px-4" aria-busy={bz.is('fxsrc')} disabled={bz.is('fxsrc')}><Busy busy={bz.is('fxsrc')} label={t('common.saving')}>{t('fx.save_source')}</Busy></button>
		</form>
		<div>
			<h3 class="font-semibold">{t('fx.latest')}</h3>
			<p>{fx?.latest ? t('fx.rate', { day: fx.latest.day, buy: fx.latest.buy, sell: fx.latest.sell, source: t(`fx.source.${fx.latest.source}` as Parameters<typeof t>[0]) }) : t('fx.no_rate')}</p>
			<p>EUR · {fx?.latest_eur ? t('fx.rate', { day: fx.latest_eur.day, buy: fx.latest_eur.buy, sell: fx.latest_eur.sell, source: t(`fx.source.${fx.latest_eur.source}` as Parameters<typeof t>[0]) }) : t('fx.no_rate')}</p>
			{#if fx?.reference.length}
				<h3 class="mt-2 font-semibold">{t('fx.reference')}</h3>
				<p class="text-xs text-muted">{t('fx.reference_help')}</p>
				<table class="num mt-1 w-full text-sm" data-testid="fx-reference">
					<tbody>
						{#each fx.reference as r (r.currency)}
							<tr class="border-b border-line/60"><th class="py-1 text-left font-semibold">{r.currency}</th><td>{r.day}</td><td class="text-right">{r.sell}</td></tr>
						{/each}
					</tbody>
				</table>
			{/if}
			<h3 class="mt-2 font-semibold">{t('fx.job')}</h3>
			{#if fx?.job.last_ok}<p>{t('fx.last_ok', { date: fx.job.last_ok })}</p>{/if}
			{#if fx?.job.last_error}<p>{t('fx.last_error', { error: fx.job.last_error })}</p>{/if}
			{#if fx?.job.paused}<p class="font-semibold text-ink">{t('fx.paused')}</p>{/if}
		</div>
		<form onsubmit={(e) => bz.run('rate', () => saveRate(e))} class="flex flex-col gap-2">
			<h3 class="font-semibold">{t('fx.manual_rate')}</h3>
			<label class="flex flex-col">{t('fx.currency')}<select class="min-h-11 rounded-lg border border-line bg-surface2 px-3" bind:value={rateCurrency}><option value="USD">USD</option><option value="EUR">EUR</option></select></label>
			<label class="flex flex-col">{t('fx.day')}<input class="min-h-11 rounded-lg border border-line bg-surface2 px-3" type="date" required bind:value={rateDay} /></label>
			<label class="flex flex-col">{t('fx.buy')}<input class="min-h-11 rounded-lg border border-line bg-surface2 px-3" inputmode="decimal" required bind:value={rateBuy} /></label>
			<label class="flex flex-col">{t('fx.sell')}<input class="min-h-11 rounded-lg border border-line bg-surface2 px-3" inputmode="decimal" bind:value={rateSell} /></label>
			<button class="self-start min-h-11 rounded-lg border border-line px-4" aria-busy={bz.is('rate')} disabled={bz.is('rate')}><Busy busy={bz.is('rate')} label={t('common.saving')}>{t('common.save')}</Busy></button>
		</form>
		<button class="self-start min-h-11 rounded-lg border border-line px-4" aria-busy={bz.is('fetch')} disabled={bz.is('fetch')} onclick={() => bz.run('fetch', fetchFx)}><Busy busy={bz.is('fetch')} label={t('common.working')}>{t('fx.fetch')}</Busy></button>
		{#if fxMsg}<p role="status">{fxMsg}</p>{/if}
		{#if fxError}<p role="alert" class="text-exp">{fxError}</p>{/if}
	</section>

	<section class="flex flex-col gap-3 border-t border-line pt-4" aria-labelledby="ep-title" data-testid="admin-endpoint">
		<h2 id="ep-title" class="font-semibold">{t('ai.admin.title')}</h2>
		<p class="text-sm text-muted">{t('ai.admin.lead')}</p>
		<form onsubmit={(e) => bz.run('ep', () => saveEndpoint(e))} class="flex flex-col gap-2">
			<label class="flex flex-col">{t('ai.admin.url')}<input class="{field} num" type="url" required placeholder="http://192.168.1.50:11434/v1" bind:value={epUrl} /><span class="text-xs text-muted">{t('ai.admin.url_hint')}</span></label>
			<label class="flex flex-col">{t('ai.admin.model')}<input class={field} required bind:value={epModel} /></label>
			<label class="flex flex-col">{t('ai.admin.key')}<input class="{field} num" type="password" autocomplete="new-password" placeholder={endpoint?.key_set ? '••••••••••••••••' : ''} bind:value={epKey} /><span class="text-xs text-muted">{endpoint?.key_set ? t('ai.key_saved', { date: endpoint.key_updated_at ?? '' }) + ' · ' : ''}{t('ai.admin.key_hint')}</span></label>
			{#if endpoint?.key_set}<label class="flex min-h-11 items-center gap-3 text-sm"><input type="checkbox" class="size-5 accent-[var(--acc)]" bind:checked={epClearKey} />{t('ai.admin.clear_key')}</label>{/if}
			<div class="flex flex-wrap gap-2">
				<button class={small} aria-busy={bz.is('ep')} disabled={bz.is('ep')}><Busy busy={bz.is('ep')} label={t('common.saving')}>{t('ai.admin.save')}</Busy></button>
				<button type="button" class={small} disabled={!endpoint?.configured || bz.is('eptest')} aria-busy={bz.is('eptest')} onclick={() => bz.run('eptest', testEndpoint)}><Busy busy={bz.is('eptest')} label={t('common.testing')}>{t('ai.admin.test')}</Busy></button>
				{#if endpoint?.configured}<button type="button" class="{small} text-exp" aria-busy={bz.is('epdel')} disabled={bz.is('epdel')} onclick={() => bz.run('epdel', removeEndpoint)}><Busy busy={bz.is('epdel')} label={t('common.working')}>{t('ai.admin.remove')}</Busy></button>{/if}
			</div>
		</form>
		{#if epTest?.ok}<p role="status" class="flex items-center gap-2 text-sm font-semibold text-inc"><CircleCheck class="size-5" aria-hidden="true" />{t('ai.test_ok')}</p>
		{:else if epTest}<p role="alert" class="flex items-center gap-2 text-sm font-semibold text-exp"><CircleAlert class="size-5" aria-hidden="true" />{t('ai.test_fail', { why: errorText(epTest.code ?? 'llm_unavailable') })}</p>{/if}
		{#if epMsg}<p role="status" class="text-sm text-inc">{epMsg}</p>{/if}
		{#if epError}<p role="alert" class="text-exp">{epError}</p>{/if}
	</section>

	<section class="flex flex-col gap-2 border-t border-line pt-4" aria-labelledby="diag-title" data-testid="admin-diagnostics">
		<h2 id="diag-title" class="font-semibold">{t('diag.title')}</h2>
		<p class="text-sm text-muted">{t('diag.lead')}</p>
		{#if diag}
			<dl class="grid grid-cols-[auto_1fr] gap-x-4 gap-y-1 rounded-xl border border-line/60 p-3 text-sm">
				<dt class="text-muted">{t('diag.client_ip')}</dt><dd class="break-all font-mono" data-testid="diag-ip">{diag.client_ip}</dd>
				<dt class="text-muted">{t('diag.peer')}</dt><dd class="break-all font-mono">{diag.peer}</dd>
				<dt class="text-muted">{t('diag.trust')}</dt><dd>{diag.trust_proxy ? t('diag.on') : t('diag.off')}</dd>
				<dt class="text-muted">{t('diag.match')}</dt><dd>{t(`diag.match.${diag.proxy_match}` as Key)}</dd>
				<dt class="text-muted">{t('diag.mcp')}</dt><dd>{diag.mcp_refused ? t('diag.mcp.refused') : t('diag.mcp.open')}</dd>
				{#if diag.caddy_cidrs.length || diag.tunnel_cidrs.length}<dt class="text-muted">{t('diag.cidrs')}</dt><dd class="break-all font-mono">{[...diag.caddy_cidrs, ...diag.tunnel_cidrs].join(', ')}</dd>{/if}
			</dl>
		{/if}
	</section>

	<section class="flex flex-col gap-2 border-t border-line pt-4" aria-labelledby="mcp-title">
		<h2 id="mcp-title" class="font-semibold">{t('mcp.title')}</h2>
		<p class="text-sm text-muted">{t('mcp.lead')}</p>
		{#if mcp}
			<label class="flex min-h-11 items-center gap-3"><input type="checkbox" class="size-5" checked={mcp.enabled} onchange={(e) => run(() => ok(client.PUT('/admin/mcp', { body: { enabled: e.currentTarget.checked } })))} />{t('mcp.enabled')}</label>
		{/if}
	</section>

	<section class="flex flex-col gap-2 border-t border-line pt-4" aria-labelledby="pat-title">
		<h2 id="pat-title" class="font-semibold">{t('pat.title')}</h2>
		<p class="text-sm text-muted">{t('pat.lead')}</p>
		{#if !patterns.length}<p class="text-sm">{t('pat.empty')}</p>{/if}
		<ul class="divide-y divide-line/60 rounded-xl border border-line/60">
			{#each patterns as p (p.id)}
				<li class="flex flex-col gap-2 p-3" data-testid="pattern-row">
					<div class="min-w-0">
						<p class="break-all font-medium">{t('pat.row', { domain: p.domain, kind: t(`pat.kind.${p.kind}` as Key) })}</p>
						<p class="break-all text-xs text-muted">{t('pat.by', { who: p.creator ?? '—', date: p.created_at })}</p>
						<p class="mt-1 flex flex-wrap gap-1.5 text-xs">
							<span class="rounded-full border border-line px-2 py-0.5 {p.shared ? 'bg-incf/15 text-inc' : 'bg-surface2 text-muted'}">{p.shared ? t('pat.shared') : t('pat.private')}</span>
							{#if p.disabled}<span class="rounded-full border border-line bg-surface2 px-2 py-0.5 text-muted">{t('pat.disabled')}</span>{/if}
						</p>
					</div>
					<div class="flex flex-wrap gap-2">
						<button class={small} aria-label={t(p.shared ? 'pat.unshare_named' : 'pat.share_named', { domain: p.domain })} onclick={() => patch(p, { shared: !p.shared })}>{p.shared ? t('pat.unshare') : t('pat.share')}</button>
						<button class={small} aria-label={t(p.disabled ? 'pat.enable_named' : 'pat.disable_named', { domain: p.domain })} onclick={() => patch(p, { disabled: !p.disabled })}>{p.disabled ? t('pat.enable') : t('pat.disable')}</button>
						<button class="{small} text-exp" aria-label={t('pat.delete_named', { domain: p.domain })} onclick={() => dropPattern(p)}>{t('pat.delete')}</button>
					</div>
				</li>
			{/each}
		</ul>
	</section>
	</div>
	{/if}
</div>
