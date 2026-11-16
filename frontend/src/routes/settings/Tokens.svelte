<script lang="ts">
	import { ArrowLeftRight, CalendarClock, CalendarRange, Check, CircleAlert, CircleCheck, Clock, Copy, Eye, KeyRound, Landmark, Tags, Plus, Terminal, Trash2, TriangleAlert } from '@lucide/svelte';
	import { client, codeOf, ok, type Schemas } from '#lib/api.ts';
	import { errorText, i18n, t } from '#lib/i18n.svelte.ts';
	import Loader from '#lib/ui/Loader.svelte';
	import Busy from '#lib/ui/Busy.svelte';
	import { busyKey } from '#lib/busy.svelte.ts';
	import TokenDialog from './TokenDialog.svelte';
	import ConnectedApps from './ConnectedApps.svelte';
	const bz = busyKey();

	type Tk = Schemas['TokenOut'];
	let tokens = $state<Tk[]>([]),
		name = $state(''),
		days = $state(90),
		created = $state<{ name: string; token: string } | null>(null),
		copied = $state<'' | 'token' | 'cmd'>(''),
		manual = $state(false),
		leaving = $state(false),
		revoking = $state<Tk | null>(null),
		error = $state(''),
		loaded = $state(false),
		extra = $state<Record<string, boolean>>({});
	const EXTRA = ['entries:write', 'budgets:write', 'accounts:write', 'categories:write', 'delete'] as const;
	const SCOPES = { read: Eye, 'entries:write': ArrowLeftRight, 'budgets:write': CalendarRange, 'accounts:write': Landmark, 'categories:write': Tags, delete: Trash2 } as const;
	type Scope = keyof typeof SCOPES;
	const btn = 'inline-flex min-h-11 items-center justify-center gap-2 rounded-lg px-4 text-sm font-semibold';
	async function run(f: () => Promise<unknown>) {
		error = '';
		try {
			await f();
			tokens = await ok(client.GET('/me/tokens'));
			loaded = true;
		} catch (err) {
			if (codeOf(err) !== 'unauthorized') error = errorText(codeOf(err));
		}
	}
	$effect(() => {
		void run(async () => {});
	});
	const create = (e: SubmitEvent) => {
		e.preventDefault();
		return run(async () => {
			created = { name, token: (await ok(client.POST('/me/tokens', { body: { name, scopes: ['read', ...EXTRA.filter((sc) => extra[sc])], days } }))).token };
			copied = '';
			manual = false;
			name = '';
		});
	};
	const command = $derived(created ? `claude mcp add --transport http coincraft ${location.origin}/mcp --header "Authorization: Bearer ${created.token}"` : '');
	async function copy(text: string, what: 'token' | 'cmd') {
		manual = false;
		let done = false;
		try {
			await navigator.clipboard.writeText(text);
			done = true;
		} catch {
			// No clipboard API (plain http off localhost): the textarea goes inside the modal, since everything outside it is inert.
			const ta = Object.assign(document.createElement('textarea'), { value: text });
			(document.querySelector('dialog[open]') ?? document.body).append(ta);
			ta.select();
			done = document.execCommand('copy');
			ta.remove();
		}
		if (done) return void (copied = what);
		manual = true;
		const el = document.getElementById(what === 'token' ? 'new-token' : 'mcp-command')!;
		if (el instanceof HTMLInputElement) el.select();
		else getSelection()?.selectAllChildren(el);
	}
	const finish = () => (created = null), leaveOrFinish = () => (copied ? finish() : (leaving = true));
	const ago = (iso: string) => {
		const min = Math.round((Date.now() - Date.parse(iso)) / 60_000),
			f = new Intl.RelativeTimeFormat(i18n.lang, { numeric: 'auto', style: 'short' });
		return min < 60 ? f.format(-min, 'minute') : min < 1440 ? f.format(-Math.round(min / 60), 'hour') : f.format(-Math.round(min / 1440), 'day');
	};
	const left = (iso: string) => Math.ceil((Date.parse(iso) - Date.now()) / 86_400_000);
</script>

{#snippet chip(sc: string)}
	{@const Icon = SCOPES[sc as Scope]}
	<li class="inline-flex h-7 items-center gap-1.5 rounded-full border pl-2 pr-2.5 text-xs font-semibold {sc === 'delete' ? 'border-exp/40 bg-exp/10 text-exp' : 'border-line bg-surface2 text-ink'}">{#if Icon}<Icon class="size-3.5" aria-hidden="true" />{t(`scope.${sc as Scope}`)}{:else}{sc}{/if}</li>
{/snippet}
{#snippet meta(tk: Tk)}
	{@const n = left(tk.expires_at)}
	<p class="flex flex-wrap gap-x-4 gap-y-1 text-xs text-muted">
		<span class="inline-flex items-center gap-1.5"><CalendarClock class="size-3.5" aria-hidden="true" />{t('settings.tokens.created_on', { date: tk.created })}</span>
		<span class="inline-flex items-center gap-1.5"><Clock class="size-3.5" aria-hidden="true" />{tk.last_used_at ? t('settings.tokens.used', { when: ago(tk.last_used_at) }) : t('settings.tokens.never')}</span>
		<span class="inline-flex items-center gap-1.5 {tk.expires_soon ? 'font-semibold text-warn' : ''}">
			{#if tk.expires_soon}<TriangleAlert class="size-3.5" aria-hidden="true" />{:else}<CalendarRange class="size-3.5" aria-hidden="true" />{/if}{t('settings.tokens.expires', { date: tk.expires })}{tk.expires_soon ? (n > 0 ? t('settings.tokens.in_days', { n: String(n) }) : t('settings.tokens.expired')) : ''}
		</span>
	</p>
{/snippet}
{#snippet copyBtn(what: 'token' | 'cmd', text: string, label: string, primary: boolean)}
	<button type="button" onclick={() => copy(text, what)} class="{btn} w-full shrink-0 sm:w-auto sm:min-w-32 {copied === what ? 'border border-inc bg-inc/10 text-inc' : primary ? 'bg-acc text-white' : 'border border-line bg-surface'}">
		{#if copied === what}<Check class="size-4" aria-hidden="true" />{t('settings.tokens.copied')}{:else}<Copy class="size-4" aria-hidden="true" />{label}{/if}
	</button>
{/snippet}

<section class="flex flex-col gap-4">
	<div class="rounded-xl border border-line/60 bg-surface p-4 lg:p-6">
		<div class="flex items-start gap-3">
			<span class="grid size-10 shrink-0 place-items-center rounded-lg bg-surface2 text-acct"><KeyRound class="size-5" aria-hidden="true" /></span>
			<div class="min-w-0"><h2 class="text-xl font-semibold">{t('settings.tokens')}</h2><p class="mt-1 text-sm text-muted">{t('settings.tokens.intro')}</p></div>
		</div>
		{#if error}<p role="alert" class="mt-3 text-exp">{error}</p>{/if}
		<div class="mt-4">
			{#if !loaded && !error}<Loader label={t('common.loading')} />
			{:else if loaded && !tokens.length}
				<div class="rounded-xl border border-dashed border-line p-6 text-center">
					<span class="mx-auto grid size-12 place-items-center rounded-full bg-surface2 text-muted"><KeyRound class="size-6" aria-hidden="true" /></span>
					<p class="mt-3 font-semibold">{t('settings.tokens.empty')}</p>
					<p class="mt-1 text-sm text-muted">{t('settings.tokens.empty_hint')}</p>
				</div>
			{:else}
				<ul class="divide-y divide-line">
					{#each tokens as tk, n (tk.id)}
						<li class="flex flex-col justify-between gap-3 py-4 first:pt-0 last:pb-0 sm:flex-row sm:items-start">
							<div class="min-w-0 space-y-2">
								<p class="break-words text-[15px] font-semibold">{tk.name}</p>
								<ul class="flex flex-wrap gap-1.5" aria-label={t('settings.tokens.scopes')}>{#each tk.scopes as sc (sc)}{@render chip(sc)}{/each}</ul>
								{@render meta(tk)}
							</div>
							<button type="button" class="{btn} w-full shrink-0 border border-exp text-exp sm:w-auto" aria-label={t('settings.tokens.revoke_named', { n: String(n + 1), name: tk.name, date: tk.expires })} onclick={() => (revoking = tk)}><Trash2 class="size-4" aria-hidden="true" />{t('settings.tokens.revoke')}</button>
						</li>
					{/each}
				</ul>
			{/if}
		</div>
	</div>

	<div class="rounded-xl border border-line/60 bg-surface p-4 lg:p-6">
		<h2 class="text-xl font-semibold">{t('settings.tokens.title')}</h2>
		<form onsubmit={(e) => bz.run('new', () => create(e))} class="mt-4 space-y-4">
			<div>
				<label for="tk-name" class="mb-1.5 block text-sm font-semibold">{t('settings.tokens.name')}</label>
				<input id="tk-name" class="min-h-11 w-full rounded-lg border border-line bg-surface2 px-3 text-[15px]" maxlength="100" required placeholder={t('settings.tokens.name_ph')} bind:value={name} />
			</div>
			<fieldset>
				<legend class="mb-1.5 text-sm font-semibold">{t('settings.tokens.scopes')}</legend>
				<div class="space-y-2">
					{#each ['read', ...EXTRA] as sc (sc)}
						{@const Icon = SCOPES[sc as Scope]}
						{@const danger = sc === 'delete'}
						<label class="flex min-h-11 items-start gap-3 rounded-lg border p-3 {danger ? 'border-exp/40' : 'border-line'} {sc === 'read' || extra[sc] ? 'bg-surface2' : ''}">
							{#if sc === 'read'}<input type="checkbox" class="mt-0.5 size-5 shrink-0" checked disabled />{:else}<input type="checkbox" class="mt-0.5 size-5 shrink-0" bind:checked={extra[sc]} />{/if}
							<span class="min-w-0">
								<span class="flex items-center gap-1.5 text-[15px] font-semibold {danger ? 'text-exp' : ''}"><Icon class="size-4" aria-hidden="true" />{t(`scope.${sc as Scope}`)}{#if sc === 'read'}<span class="text-xs font-normal text-muted">· {t('scope.always')}</span>{/if}</span>
								<span class="mt-0.5 block text-sm text-muted">{t(`scope.${sc as Scope}.desc`)}</span>
							</span>
						</label>
					{/each}
				</div>
				<p role="status" class="text-sm font-semibold text-warn {extra.delete && !extra['entries:write'] && !extra['budgets:write'] ? 'mt-2' : 'hidden'}">{extra.delete && !extra['entries:write'] && !extra['budgets:write'] ? t('scope.delete.hint') : ''}</p>
			</fieldset>
			<div>
				<label for="tk-days" class="mb-1.5 block text-sm font-semibold">{t('settings.tokens.expiry')}</label>
				<select id="tk-days" bind:value={days} class="min-h-11 w-full rounded-lg border border-line bg-surface2 px-3 text-[15px] sm:max-w-xs">
					{#each [30, 90, 180, 365] as d (d)}<option value={d}>{t('settings.tokens.days', { n: String(d) })}</option>{/each}
				</select>
			</div>
			<button class="{btn} w-full bg-acc text-white sm:w-auto" aria-busy={bz.is('new')} disabled={bz.is('new')}><Busy busy={bz.is('new')} label={t('common.working')}><Plus class="size-4" aria-hidden="true" />{t('settings.tokens.new')}</Busy></button>
		</form>
	</div>

	<ConnectedApps />
</section>

{#if created}
	<TokenDialog title={t('settings.tokens.created_title')} icon={CircleCheck} tone="bg-inc/10 text-inc" onrequestclose={() => leaving || leaveOrFinish()}>
			<p class="flex gap-2 rounded-lg border border-warn/50 bg-warn/10 px-3 py-2 text-sm font-semibold"><TriangleAlert class="mt-0.5 size-4 shrink-0 text-warn" aria-hidden="true" />{t('settings.tokens.copy_warn')}</p>
			<div>
				<label for="new-token" class="mb-1.5 block text-sm font-semibold">{t('settings.tokens.token')} <span class="font-normal text-muted">· {created.name}</span></label>
				<div class="flex flex-col gap-2 sm:flex-row">
					<input id="new-token" readonly value={created.token} data-testid="new-token" onfocus={(e) => e.currentTarget.select()} class="min-h-11 min-w-0 flex-1 truncate rounded-lg border border-line bg-surface2 px-3 font-mono text-sm" />
					{@render copyBtn('token', created.token, t('settings.tokens.copy'), true)}
				</div>
			</div>
			<div>
				<p class="mb-1.5 flex items-center gap-1.5 text-sm font-semibold"><Terminal class="size-4" aria-hidden="true" />{t('settings.tokens.how')}</p>
				<div class="rounded-lg border border-line bg-surface2 p-3"><code class="block break-all font-mono text-xs leading-relaxed" id="mcp-command" data-testid="mcp-command">{command}</code></div>
				<div class="mt-2">{@render copyBtn('cmd', command, t('settings.tokens.copy_cmd'), false)}</div>
				<p class="mt-2 text-xs text-muted">{t('settings.tokens.lan_note')}</p>
			</div>
			<p role="status" class="sr-only">{copied ? t('settings.tokens.copied') : ''}</p>
			{#if manual}<p role="status" class="text-sm font-semibold text-warn">{t('settings.tokens.manual')}</p>{/if}
			{#if leaving}
				<div role="alert" class="flex gap-2 rounded-lg border border-exp bg-exp/10 px-3 py-2 text-sm">
				<CircleAlert class="mt-0.5 size-4 shrink-0 text-exp" aria-hidden="true" />
				<p><span class="block font-semibold text-exp">{t('settings.tokens.not_copied')}</span>{t('settings.tokens.not_copied_hint')}</p>
			</div>
			{/if}
			{#snippet actions()}
				{#if leaving}
				<button type="button" class="{btn} border border-line" onclick={() => (leaving = false)}>{t('settings.tokens.back')}</button>
				<button type="button" class="{btn} bg-expf text-white" onclick={() => ((leaving = false), finish())}>{t('settings.tokens.close_anyway')}</button>
				{:else}
				<button type="button" class="{btn} {copied ? 'bg-acc text-white' : 'border border-line'}" onclick={leaveOrFinish}><Check class="size-4" aria-hidden="true" />{t('settings.tokens.done')}</button>
				{/if}
			{/snippet}
		</TokenDialog>
{/if}

{#if revoking}
	{@const tk = revoking}
	<TokenDialog title={t('settings.tokens.revoke_title', { name: tk.name })} icon={TriangleAlert} tone="bg-exp/10 text-exp" onrequestclose={() => (revoking = null)}>
		<p class="text-sm">{t('settings.tokens.revoke_body')}</p>
		{#if error}<p role="alert" class="text-sm text-exp">{error}</p>{/if}
		<div class="space-y-2 rounded-lg bg-surface2 px-3 py-2 text-sm">
			<ul class="flex flex-wrap gap-1.5" aria-label={t('settings.tokens.scopes')}>{#each tk.scopes as sc (sc)}{@render chip(sc)}{/each}</ul>
			{@render meta(tk)}
		</div>
		{#snippet actions()}
			<button type="button" class="{btn} border border-line" onclick={() => (revoking = null)}>{t('common.cancel')}</button>
			<button type="button" class="{btn} bg-expf text-white" aria-busy={bz.is('revoke')} disabled={bz.is('revoke')} onclick={() => bz.run('revoke', () => run(() => client.DELETE('/me/tokens/{id}', { params: { path: { id: tk.id } } })).then(() => error || (revoking = null)))}><Busy busy={bz.is('revoke')} label={t('common.working')}><Trash2 class="size-4" aria-hidden="true" />{t('settings.tokens.revoke_go')}</Busy></button>
		{/snippet}
	</TokenDialog>
{/if}
