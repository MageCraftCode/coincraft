<script lang="ts">
	import ProviderReauth from '#lib/ui/ProviderReauth.svelte';
	import { goto } from '$app/navigation';
	import { Lock, RotateCcw, ShieldCheck, Smartphone, Trash2 } from '@lucide/svelte';
	import RecoveryDialog from './RecoveryDialog.svelte';
	import { client, codeOf, ok, type Schemas } from '#lib/api.ts';
	import { errorText, t } from '#lib/i18n.svelte.ts';
	import { renderSVG } from 'uqr';
	import { me as profile } from '#lib/me.svelte.ts';
	import Loader from '#lib/ui/Loader.svelte';
	import Busy from '#lib/ui/Busy.svelte';
	import { busyKey } from '#lib/busy.svelte.ts';
	import { clearOfflineOnSignOut } from '#lib/offline/repository.ts';
	import { invalidateConnectionSession, requireServerProfile } from '#lib/connectivity.svelte.ts';
	import { resetSummary } from '#lib/summary.svelte.ts';
	const bz = busyKey();

	let { me, reload }: { me: Schemas['MeOut']; reload: () => Promise<void> } = $props();
	let sessions = $state<Schemas['SessionOut'][]>([]),
		trusted = $state<Schemas['TrustedDeviceOut'][]>([]),
		error = $state(''),
		loaded = $state(false),
		totpSetup = $state<Schemas['TotpSetup'] | null>(null),
		totpCode = $state(''),
		totpPw = $state(''),
		disableCode = $state(''),
		recovery = $state<string[]>([]),
		regen = $state(false);

	let providerPassword = $state('');
	let providerCode = $state('');

	async function providerLink(e: SubmitEvent) {
		e.preventDefault();
		error = '';
		const body = { password: providerPassword, totp_code: me.totp_enabled ? providerCode.trim() : undefined };
		providerPassword = providerCode = '';
		try {
			if (me.oidc_linked) {
				await client.DELETE('/me/oidc', { body });
				await Promise.all([load(), reload()]);
			} else {
				const { url } = await ok(client.POST('/me/oidc', { body }));
				location.assign(url);
			}
		} catch (err) {
			error = errorText(codeOf(err));
		}
	}

	async function load() {
		[sessions, trusted] = await Promise.all([ok(client.GET('/me/sessions')), ok(client.GET('/me/trusted-devices'))]);
		loaded = true;
	}
	/** Runs an action and reloads; any failure lands in the alert (401 already went to /login). */
	async function run(f: () => Promise<unknown>) {
		error = '';
		try {
			await f();
			await Promise.all([load(), reload()]);
		} catch (err) {
			if (codeOf(err) !== 'unauthorized') error = errorText(codeOf(err));
		}
	}
	$effect(() => {
		void run(async () => {});
	});

	const startTotp = () => run(async () => (totpSetup = await ok(client.POST('/me/totp/setup'))));
	// The password never stays in the field, whether the call worked or not.
	async function enableTotp(e: SubmitEvent) {
		e.preventDefault();
		await run(async () => {
			recovery = (await ok(client.POST('/me/totp/enable', { body: { code: totpCode, password: totpPw } }))).recovery_codes;
			totpSetup = null;
			totpCode = '';
		});
		totpPw = '';
	}
	async function disableTotp(e: SubmitEvent) {
		e.preventDefault();
		await run(async () => {
			await client.POST('/me/totp/disable', { body: { password: totpPw, totp_code: disableCode } });
			recovery = [];
		});
		totpPw = disableCode = '';
	}
	// No bulk endpoint: revoke every other session, then end this one. Any failure keeps the user here with a fresh list.
	async function signOutAll() {
		const userId = profile.id;
		invalidateConnectionSession();
		requireServerProfile();
		error = '';
		const failed = (await Promise.allSettled(sessions.filter((s) => !s.current).map((s) => client.DELETE('/me/sessions/{id}', { params: { path: { id: s.id } } })))).find((r) => r.status === 'rejected');
		try {
			if (failed) throw failed.reason;
			await client.POST('/auth/logout');
		} catch (err) {
			if (codeOf(err) !== 'unauthorized') error = errorText(codeOf(err));
			await load().catch(() => {});
			return;
		}
		profile.loaded = true;
		profile.id = '';
		profile.email = '';
		profile.display_name = '';
		resetSummary();
		try {
			await clearOfflineOnSignOut(userId || undefined);
		} catch (clearError) {
			console.error('Offline data could not be cleared on sign-out', clearError);
			error = t('offline.storage_error');
			return;
		}
		await goto('/login');
	}

	const card = 'flex flex-col gap-3 rounded-xl border border-line/60 bg-surface p-4';
	const input = 'min-h-11 rounded-lg border border-line bg-surface2 px-3';
	const btn = 'inline-flex min-h-11 items-center self-start rounded-lg border border-line px-4 text-sm font-semibold';
</script>

<div class="flex flex-col gap-4">
	{#if regen}<RecoveryDialog hasPassword={me.has_password} email={me.email} left={me.recovery_codes_left} ondone={() => ((regen = false), void run(async () => {}))} />{/if}
	{#if error}<p role="alert" class="text-exp">{error}</p>{/if}
	{#if me.oidc_linked || me.oidc_available}
		<div class={card}>
			<h2 class="text-xl font-semibold">{t('oidc.settings')}</h2>
			{#if me.oidc_linked}<p class="text-sm text-muted">{t('oidc.linked')}</p>{/if}
			{#if me.has_password}
				<form class="flex flex-col gap-3" onsubmit={(e) => bz.run('provider', () => providerLink(e))}>
					<label class="flex flex-col gap-1">{t('settings.password.current')}<input class={input} type="password" autocomplete="current-password" required bind:value={providerPassword} /></label>
					{#if me.totp_enabled}
						<label class="flex flex-col gap-1">{t('login.totp')}<input class={input} autocomplete="one-time-code" required bind:value={providerCode} /></label>
					{/if}
					<button class={btn} disabled={bz.is('provider')}>{t(me.oidc_linked ? 'oidc.unlink' : 'oidc.link')}</button>
				</form>
			{:else}
				<a class={btn} href="/settings?tab=profile">{t('oidc.create_password')}</a>
			{/if}
		</div>
	{/if}
	<div class={card}>
		<div class="flex items-start gap-3">
			<span class="grid size-10 shrink-0 place-items-center rounded-lg bg-surface2 text-acct"><Lock class="size-5" aria-hidden="true" /></span>
			<div class="min-w-0">
				<h2 class="text-xl font-semibold">{t('settings.totp')}</h2>
				<p class="mt-1 text-sm text-muted">{t('rc.sub')}</p>
			</div>
		</div>
		{#if me.totp_enabled}
			<p class="flex flex-wrap items-center gap-2"><span class="inline-flex items-center rounded-full bg-inc/15 px-2 py-0.5 text-xs font-semibold text-inc">{t('settings.totp.enabled')}</span><span class="text-sm text-muted">{t('rc.left', { left: String(me.recovery_codes_left) })}</span></p>
			<button type="button" class={btn} onclick={() => (regen = true)}><RotateCcw class="size-4" aria-hidden="true" />{t('rc.regen')}</button>
			<form onsubmit={(e) => bz.run('totp', () => disableTotp(e))} class="flex flex-col gap-3">
				{#if me.has_password}<label class="flex flex-col gap-1">{t('settings.totp.password')}<input class={input} type="password" autocomplete="current-password" required bind:value={totpPw} /></label>{:else}<ProviderReauth />{/if}
				<label class="flex flex-col gap-1">{t('settings.totp.disable_code')}<input class={input} autocomplete="one-time-code" required bind:value={disableCode} /></label>
				<button class="{btn} text-exp" aria-busy={bz.is('totp')} disabled={bz.is('totp')}><Busy busy={bz.is('totp')} label={t('common.working')}>{t('settings.totp.disable')}</Busy></button>
			</form>
		{:else if totpSetup}
			<form onsubmit={(e) => bz.run('totp', () => enableTotp(e))} class="flex flex-col gap-3">
				<!-- Rendered locally: the secret never leaves the browser. White quiet zone keeps it scannable in dark theme. -->
				<div role="img" aria-label={t('settings.totp.qr_alt')} class="size-52 self-center [&>svg]:size-full">{@html renderSVG(totpSetup.otpauth_url, { border: 2, blackColor: '#000', whiteColor: '#fff' })}</div>
				<p class="text-sm">{t('settings.totp.key')}</p>
				<div class="flex items-center gap-2">
					<code class="font-mono text-sm" data-testid="totp-secret">{#each totpSetup.secret.match(/.{1,4}/g) ?? [] as g, i (i)}<span class="mr-2 inline-block">{g}</span>{/each}</code>
					<button type="button" class={btn} onclick={() => navigator.clipboard?.writeText(totpSetup?.secret ?? '')}>{t('settings.totp.copy')}</button>
				</div>
				<label class="flex flex-col gap-1">{t('settings.totp.code')}<input class={input} inputmode="numeric" autocomplete="one-time-code" required bind:value={totpCode} /></label>
				{#if me.has_password}<label class="flex flex-col gap-1">{t('settings.totp.password')}<input class={input} type="password" autocomplete="current-password" required bind:value={totpPw} /></label>{:else}<ProviderReauth />{/if}
				<button class={btn} aria-busy={bz.is('totp')} disabled={bz.is('totp')}><Busy busy={bz.is('totp')} label={t('common.working')}>{t('settings.totp.enable')}</Busy></button>
			</form>
		{:else}<button class={btn} aria-busy={bz.is('setup')} disabled={bz.is('setup')} onclick={() => bz.run('setup', startTotp)}><Busy busy={bz.is('setup')} label={t('common.working')}>{t('settings.totp.setup')}</Busy></button>{/if}
		{#if recovery.length}<p>{t('settings.totp.recovery')}</p><ul class="font-mono">{#each recovery as c (c)}<li>{c}</li>{/each}</ul>{/if}
	</div>

	<div class={card}>
		<h2 class="font-semibold">{t('settings.sessions')}</h2>
		{#if !loaded && !error}<Loader label={t('common.loading')} />{/if}
		<ul>
			{#each sessions as s, n (s.id)}
				<li class="flex flex-wrap items-center justify-between gap-2 border-b border-line py-2 last:border-0">
					<span class="min-w-0 break-words">{s.user_agent || t('settings.sessions.unknown')} · {s.last_seen}{s.current ? ` ${t('settings.sessions.current')}` : ''}</span>
					{#if !s.current}<button class="min-h-11 px-2 text-exp" aria-label={t('settings.sessions.sign_out_named', { n: String(n + 1), device: s.user_agent || t('settings.sessions.unknown'), seen: s.last_seen })} onclick={() => run(() => client.DELETE('/me/sessions/{id}', { params: { path: { id: s.id } } }))}>{t('settings.sessions.sign_out')}</button>{/if}
				</li>
			{/each}
		</ul>
		<button class="{btn} text-exp" aria-busy={bz.is('all')} disabled={bz.is('all')} onclick={() => bz.run('all', signOutAll)}><Busy busy={bz.is('all')} label={t('common.working')}>{t('settings.sign_out_all')}</Busy></button>
	</div>

	<div class={card}>
		<div class="flex items-start gap-3">
			<span class="grid size-10 shrink-0 place-items-center rounded-lg bg-surface2 text-acct"><ShieldCheck class="size-5" aria-hidden="true" /></span>
			<div class="min-w-0">
				<h2 class="text-xl font-semibold">{t('settings.trusted')}</h2>
				<p class="mt-1 text-sm text-muted">{t('settings.trusted.sub')}</p>
			</div>
		</div>
		{#if loaded && !trusted.length}
			<p class="rounded-xl bg-surface2 px-4 py-6 text-center text-sm text-muted">{t('settings.trusted.empty')}</p>
		{:else}
			<ul class="divide-y divide-line">
				{#each trusted as d, n (d.id)}
					<li class="flex flex-col gap-2 py-3 first:pt-1 sm:flex-row sm:items-center sm:justify-between sm:gap-4">
						<div class="min-w-0 flex-1">
							<p class="flex flex-wrap items-center gap-2 font-semibold"><Smartphone class="size-4 text-muted" aria-hidden="true" /><span class="min-w-0 break-words">{d.user_agent || t('settings.sessions.unknown')}</span>{#if d.current}<span class="inline-flex items-center rounded-full bg-acc/15 px-2 py-0.5 text-xs font-semibold text-acct">{t('settings.trusted.this')}</span>{/if}</p>
							<dl class="mt-1.5 grid grid-cols-3 gap-x-2 gap-y-1 sm:max-w-xl">
								<div><dt class="text-xs text-muted">{t('settings.trusted.added')}</dt><dd class="num text-[13px] sm:text-sm">{d.created}</dd></div>
								<div><dt class="text-xs text-muted">{t('settings.trusted.last_used')}</dt><dd class="num text-[13px] sm:text-sm">{d.last_used ?? '—'}</dd></div>
								<div><dt class="text-xs text-muted">{t('settings.trusted.expires')}</dt><dd class="num text-[13px] sm:text-sm">{d.expires}</dd></div>
							</dl>
						</div>
						<button class="inline-flex min-h-11 items-center gap-1.5 self-start rounded-lg border border-line px-3 text-sm font-semibold text-exp" aria-label={t('settings.trusted.remove_named', { n: String(n + 1), device: d.user_agent || t('settings.sessions.unknown') })} onclick={() => run(() => client.DELETE('/me/trusted-devices/{id}', { params: { path: { id: d.id } } }))}><Trash2 class="size-4" aria-hidden="true" />{t('settings.trusted.remove')}</button>
					</li>
				{/each}
			</ul>
		{/if}
	</div>
</div>
