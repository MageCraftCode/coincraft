<script lang="ts">
	import type { Component } from 'svelte';
	import { BellRing, CircleCheck, CircleX, FileText, Globe, Info, LocateFixed, Mail, Minus, RotateCcw, Send, Smartphone, TriangleAlert, Check } from '@lucide/svelte';
	import { client, codeOf, ok, type Schemas } from '#lib/api.ts';
	import { errorText, t } from '#lib/i18n.svelte.ts';
	import NotifSecret from './NotifSecret.svelte';
	import Busy from '#lib/ui/Busy.svelte';
	import { busyKey } from '#lib/busy.svelte.ts';
	const bz = busyKey();
	import { disablePushHere, enablePush, hasPushSubscription, pushDeviceId, pushUnavailable, type PushEnableIssue } from '#lib/push.ts';

	let { me, reload }: { me: Schemas['MeOut']; reload: () => Promise<void> } = $props();
	type Kind = 'push' | 'email' | 'telegram';
	type Note = { tone: 'ok' | 'warn' | 'err'; text: string };

	let ch = $state<Partial<Record<Kind, Schemas['ChannelOut']>>>({}),
		note = $state<Partial<Record<Kind, Note>>>({}),
		mail = $state({ host: '', port: '', username: '', from: '', to: '' }),
		chat = $state(''),
		busy = $state(false),
		typed = $state({ email: '', telegram: '' }),
		pushNote = $state<PushEnableIssue | ''>(''),
		enablingPush = $state(false),
		browserSubscribed = $state<boolean>(),
		reportError = $state(''),
		entriesError = $state(''),
		myId = $state(pushDeviceId());

	const pushUnavailableHere = pushUnavailable();
	// Notification.permission is not reactive: re-read it after an attempt and when the page returns from the system settings.
	let permission = $state<NotificationPermission | undefined>(pushUnavailableHere ? undefined : Notification.permission);
	const syncPermission = () => {
		if (!pushUnavailableHere) permission = Notification.permission;
	};

	const cfg = (k: Kind) => (ch[k]?.config ?? {}) as Record<string, string | number>;
	function fill(k: Kind) {
		const c = cfg(k);
		if (k === 'email') mail = { host: String(c.host ?? ''), port: String(c.port ?? ''), username: String(c.username ?? ''), from: String(c.from ?? ''), to: String(c.to ?? '') };
		if (k === 'telegram') chat = String(c.chat_id ?? '');
	}
	const set = (k: Kind, tone: Note['tone'], text: string) => (note[k] = { tone, text });
	async function run(k: Kind, f: () => Promise<unknown>) {
		delete note[k];
		try {
			await f();
		} catch (err) {
			const code = codeOf(err);
			set(k, code === 'chat_not_found' ? 'warn' : 'err', errorText(code));
		}
	}
	const load = async (k: Kind) => void (ch[k] = await ok(client.GET('/me/channels/{kind}', { params: { path: { kind: k } } })));
	$effect(() => {
		for (const k of ['push', 'email', 'telegram'] as const) // The first load must not overwrite what the user already typed while it was in flight.
			void load(k).then(() => (k === 'email' ? Object.values(mail).every((v) => !v) : !chat) && fill(k));
	});

	const put = (k: Kind, enabled: boolean, config: object, refill = true) =>
		run(k, async () => {
			ch[k] = await ok(client.PUT('/me/channels/{kind}', { params: { path: { kind: k } }, body: { enabled, config } }));
			if (refill) fill(k);
		});
	const SECRET = { email: 'smtp_password', telegram: 'telegram_bot_token' } as const;
	// A typed secret is saved first, so the card's Guardar cambios never drops it silently.
	const save = async (k: 'email' | 'telegram') => {
		if (busy) return;
		busy = true;
		try {
			await saveAll(k);
		} finally {
			busy = false;
		}
	};
	const saveAll = async (k: 'email' | 'telegram') => {
		const value = typed[k];
		if (value) {
			delete note[k];
			try {
				await ok(client.PUT('/me/secrets/{kind}', { params: { path: { kind: SECRET[k] } }, body: { value } }));
				typed[k] = '';
				await load(k);
			} catch (err) {
				return set(k, 'err', errorText(codeOf(err)));
			}
		}
		return saveConfig(k);
	};
	const saveConfig = (k: Kind) => put(k, ch[k]?.enabled ?? true, k === 'email' ? { ...mail, port: Number(mail.port) } : { chat_id: chat }).then(() => note[k] ?? set(k, 'ok', t('notify.saved')));
	// The backend recomputes the channel status when its secret changes: only reload.
	const afterSecret = (k: Kind) => run(k, () => load(k));
	const toggle = (k: Kind) => put(k, !ch[k]?.enabled, cfg(k), false);
	const reactivate = (k: Kind) =>
		run(k, async () => {
			ch[k] = await ok(client.POST('/me/channels/{kind}/reactivate', { params: { path: { kind: k } } }));
		});
	const probe = (k: Kind) =>
		run(k, async () => {
			const r = await ok(client.POST('/me/channels/{kind}/test', { params: { path: { kind: k } } }));
			if (r.ok) set(k, 'ok', t('notify.test_ok', { when: r.when }));
			else set(k, 'err', errorText(r.code ?? 'internal'));
		});
	const detect = () =>
		run('telegram', async () => {
			const d = await ok(client.POST('/me/channels/telegram/detect'));
			chat = d.chat_id;
			set('telegram', 'ok', t('notify.telegram.detected', { name: d.first_name }));
		});

	const enable = async () => {
		if (enablingPush) return;
		enablingPush = true;
		pushNote = '';
		try {
			const result = await enablePush();
			syncPermission();
			if (result !== 'ok') {
				pushNote = result;
				return;
			}
			myId = pushDeviceId();
			browserSubscribed = true;
		} catch {
			pushNote = 'failed';
			return;
		} finally {
			enablingPush = false;
		}
		// The device is enrolled: a failed reload is a list error, not a failed enrolment.
		await run('push', () => load('push'));
	};
	const removeDevice = (id: string) =>
		run('push', async () => {
			if (id === myId) await disablePushHere();
			else await client.DELETE('/me/push-subscriptions/{id}', { params: { path: { id } } });
			myId = pushDeviceId();
			await load('push');
		});
	const devices = $derived(ch.push?.devices ?? []);
	$effect(() => {
		if (!myId || pushUnavailableHere || enablingPush) return;
		let active = true;
		void hasPushSubscription().then((subscribed) => {
			if (active) browserSubscribed = subscribed;
		});
		return () => {
			active = false;
		};
	});
	const currentDevice = $derived(browserSubscribed === false ? undefined : devices.find((d) => d.id === myId));
	const permissionBlocked = $derived(!pushUnavailableHere && permission === 'denied');
	const pushIssue = $derived(pushUnavailableHere || pushNote || (permissionBlocked ? 'denied' : myId && ch.push && !currentDevice ? 'gone' : ''));

	async function setReport() {
		reportError = '';
		try {
			await ok(client.PATCH('/me', { body: { monthly_report: !me.monthly_report } }));
			await reload();
		} catch (err) {
			reportError = errorText(codeOf(err));
		}
	}

	async function setEntries() {
		entriesError = '';
		try {
			await ok(client.PATCH('/me', { body: { notify_entries: !me.notify_entries } }));
			await reload();
		} catch (err) {
			entriesError = errorText(codeOf(err));
		}
	}

	const KINDS: [Component, string, string][] = [
		[BellRing, 'notify.kind.reminder', 'text-acct'],
		[TriangleAlert, 'notify.kind.limit', 'text-warn'],
		[CircleX, 'notify.kind.paused', 'text-exp'],
		[FileText, 'notify.kind.report', 'text-inc']
	];
	const emailStatus = $derived(ch.email?.status ?? 'unset');
	const lbl = 'mb-1.5 block text-xs font-semibold uppercase tracking-wide text-muted';
	const field = 'min-h-11 w-full rounded-lg border border-line bg-surface2 px-3 text-sm placeholder:text-muted';
	const btn = 'inline-flex min-h-11 items-center justify-center gap-2 rounded-lg px-4 text-sm font-semibold disabled:opacity-55';
	const transient = (code: string) => /_unavailable$|^smtp_tls_failed$/.test(code);
</script>

{#snippet sw(on: boolean, label: string, off: boolean, click: () => void)}
	<button type="button" role="switch" aria-checked={on} aria-label={label} disabled={off} onclick={click} class="grid h-11 w-12 shrink-0 place-items-center disabled:opacity-55">
		<span class="relative h-6 w-11 rounded-full {on ? 'bg-incf' : 'border border-line bg-surface2'}"><span class="absolute top-0.5 size-5 rounded-full bg-white shadow {on ? 'right-0.5' : 'left-0.5'}"></span></span>
	</button>
{/snippet}

{#snippet notice(n: Note | undefined)}
	{#if n}
		<p role={n.tone === 'ok' ? 'status' : 'alert'} class="inline-flex basis-full items-start gap-1.5 text-sm lg:basis-auto {n.tone === 'ok' ? 'text-inc' : n.tone === 'warn' ? 'text-warn' : 'text-exp'}">
			{#if n.tone === 'ok'}<CircleCheck class="size-4" aria-hidden="true" />{:else}<TriangleAlert class="mt-0.5 size-4 shrink-0" aria-hidden="true" />{/if}<span>{n.text}</span>
		</p>
	{/if}
{/snippet}

{#snippet field_(id: string, label: string, ph: string, value: string, set: (v: string) => void, cls = '', inputmode: 'numeric' | undefined = undefined)}
	<div class={cls}><label for={id} class={lbl}>{label}</label><input {id} class={field} placeholder={ph} {inputmode} {value} oninput={(e) => set(e.currentTarget.value)} /></div>
{/snippet}

{#snippet frame(k: Kind, Icon: Component, title: string, desc: string, body: import('svelte').Snippet, withSave: boolean, canSwitch = true)}
	{@const c = ch[k]}
	{@const status = c?.status ?? 'unset'}
	{@const n = note[k]}
	<section class="overflow-hidden rounded-xl border border-line/60 bg-surface" aria-labelledby="h-{k}">
		<div class="flex items-start gap-3 p-4 lg:p-5">
			<span class="grid size-10 shrink-0 place-items-center rounded-lg bg-surface2 text-acct"><Icon class="size-5" aria-hidden="true" /></span>
			<div class="min-w-0 flex-1">
				<div class="flex flex-wrap items-center gap-x-3 gap-y-1">
					<h2 id="h-{k}" class="text-[15px] font-semibold">{title}</h2>
					{#if status === 'ok'}
						<span class="inline-flex items-center gap-1.5 rounded-full bg-incf/15 px-2.5 py-1 text-xs font-semibold text-inc"><CircleCheck class="size-3.5" aria-hidden="true" />{t('notify.pill.ok')}</span>
					{:else if status === 'failing'}
						<span class="inline-flex items-center gap-1.5 rounded-full bg-expf/15 px-2.5 py-1 text-xs font-semibold text-exp"><TriangleAlert class="size-3.5" aria-hidden="true" />{t('notify.pill.failing')}</span>
					{:else}
						<span class="inline-flex items-center gap-1.5 rounded-full bg-surface2 px-2.5 py-1 text-xs font-semibold text-muted"><Minus class="size-3.5" aria-hidden="true" />{t('notify.pill.none')}</span>
					{/if}
				</div>
				<p class="mt-1 text-sm text-muted">
					{#if c?.last_delivery && status !== 'unset'}<span class="num">{t(status === 'failing' ? 'notify.last_ok' : 'notify.last', { when: c.last_delivery })}</span>{:else}{desc}{/if}
				</p>
			</div>
		</div>
		{#if status === 'failing'}
			{@const code = c?.last_error_code ?? 'internal'}
			<div role="alert" class="mx-4 mb-4 rounded-lg border border-expf/50 bg-expf/10 p-3 text-sm lg:mx-5">
				<p class="inline-flex items-center gap-1.5 font-semibold text-exp"><TriangleAlert class="size-4" aria-hidden="true" />{transient(code) ? t('notify.failing.retries') : t('notify.failing.title')}</p>
				<p class="mt-1">{t('notify.failing.code')} <code class="num rounded bg-surface2 px-1.5 py-0.5 text-xs">{code}</code></p>
				<p class="mt-1 text-muted">{errorText(code)} {t('notify.failing.others')}</p>
			</div>
		{/if}
		<div class="space-y-4 px-4 pb-4 lg:px-5 lg:pb-5">{@render body()}</div>
		<div class="flex flex-wrap items-center gap-2 border-t border-line bg-surface2/40 px-4 py-3 lg:px-5">
			{#if status === 'failing'}<button type="button" class="{btn} bg-acc text-white" disabled={bz.is('re' + k)} aria-busy={bz.is('re' + k)} onclick={() => bz.run('re' + k, async () => reactivate(k))}><Busy busy={bz.is('re' + k)} label={t('common.working')}><RotateCcw class="size-4" aria-hidden="true" />{t('notify.reactivate')}</Busy></button>{/if}
			<button type="button" class="{btn} border border-line" disabled={status === 'unset' || bz.is('probe' + k)} aria-busy={bz.is('probe' + k)} onclick={() => bz.run('probe' + k, async () => probe(k))}><Busy busy={bz.is('probe' + k)} label={t('common.testing')}><Send class="size-4" aria-hidden="true" />{t('notify.test')}</Busy></button>
			{#if withSave}<button type="button" class="{btn} {status === 'unset' ? 'bg-acc text-white' : 'border border-line'}" disabled={busy} aria-busy={busy} onclick={() => save(k as 'email' | 'telegram')}><Busy {busy} label={t('common.saving')}><Check class="size-4" aria-hidden="true" />{t('notify.save')}</Busy></button>{/if}
			{@render notice(n)}
			<span class="flex items-center gap-2 text-sm lg:ml-auto">{t('notify.switch')}{@render sw(!!c?.enabled && status !== 'unset', `${t('notify.switch')}: ${title}`, status === 'unset' || !canSwitch, () => toggle(k))}</span>
		</div>
	</section>
{/snippet}

{#snippet pushBody()}
	{#if devices.length}
		<div>
			<p class="text-xs font-semibold uppercase tracking-wide text-muted">{t('notify.push.devices', { n: String(devices.length) })}</p>
			<ul class="divide-y divide-line">
				{#each devices as d (d.id)}
					<li class="flex min-h-14 items-center gap-3 py-2">
						<span class="grid size-9 place-items-center rounded-lg bg-surface2 text-muted">{#if /Android|iOS/.test(d.label)}<Smartphone class="size-5" aria-hidden="true" />{:else}<Globe class="size-5" aria-hidden="true" />{/if}</span>
						<span class="min-w-0 flex-1">
							<span class="block text-[15px]">{d.label}{#if d.id === currentDevice?.id} <span class="ml-1 rounded-full bg-acc/15 px-2 py-0.5 text-xs font-semibold text-acct">{t('notify.push.this')}</span>{/if}</span>
							<span class="num block text-xs text-muted">{t('notify.push.activated', { created: d.created })}{#if d.last_delivery}{' · '}{t('notify.push.delivered', { when: d.last_delivery })}{/if}</span>
						</span>
						<button type="button" class="min-h-11 px-2 text-sm font-semibold text-exp" aria-label={t('notify.push.remove_named', { name: d.label })} onclick={() => removeDevice(d.id)}>{t('notify.push.remove')}</button>
					</li>
				{/each}
			</ul>
		</div>
	{/if}
	{#if pushIssue}
		<p role="alert" class="inline-flex items-start gap-1.5 text-sm text-warn"><TriangleAlert class="mt-0.5 size-4 shrink-0" aria-hidden="true" />{t(`notify.push.${pushIssue}`)}</p>
	{:else if currentDevice}
		<p class="text-sm text-muted">{t('notify.push.add_hint')}</p>
	{/if}
	{#if pushIssue !== 'install' && pushIssue !== 'unsupported' && (enablingPush || pushIssue || !currentDevice)}
		<button type="button" class="{btn} w-full bg-acc text-white sm:w-auto" disabled={enablingPush} aria-busy={enablingPush} onclick={enable}>
			<Busy busy={enablingPush} label={t('common.working')}><BellRing class="size-4" aria-hidden="true" />{t(pushIssue ? 'notify.push.retry' : 'notify.push.enable')}</Busy>
		</button>
	{/if}
{/snippet}

{#snippet emailBody()}
	<div class="grid grid-cols-[1fr_6.5rem] gap-3">
		{@render field_('smtp-host', t('notify.email.host'), 'smtp.ejemplo.com', mail.host, (v) => (mail.host = v))}
		{@render field_('smtp-port', t('notify.email.port'), '587', mail.port, (v) => (mail.port = v), '', 'numeric')}
	</div>
	{@render field_('smtp-user', t('notify.email.username'), 'usuario', mail.username, (v) => (mail.username = v))}
	<div>
		<NotifSecret id="smtp-pass" label={t('notify.email.password')} kind="smtp_password" updated={ch.email?.secret_updated ?? null} hint={t('notify.email.hint')} bind:value={typed.email} disabled={busy} onchange={() => afterSecret('email')} />
	</div>
	<div class="grid gap-3 sm:grid-cols-2">
		{@render field_('smtp-from', t('notify.email.from'), 'coincraft@ejemplo.com', mail.from, (v) => (mail.from = v))}
		{@render field_('smtp-to', t('notify.email.to'), 'tu@correo.com', mail.to, (v) => (mail.to = v))}
	</div>
{/snippet}

{#snippet step(key: 'notify.telegram.howto1' | 'notify.telegram.howto3' | 'notify.telegram.howto4', parts: Record<string, string>)}
	{#each t(key, { bot: '{bot}', cmd: '{cmd}', detect: '{detect}' }).split(/(\{\w+\})/) as seg, i (i)}{@const name = /^\{(\w+)\}$/.exec(seg)?.[1]}{#if name}<span class="text-ink {name === 'cmd' ? 'num' : 'font-medium'}">{parts[name]}</span>{:else}{seg}{/if}{/each}
{/snippet}

{#snippet telegramBody()}
	<NotifSecret id="tg-token" label={t('notify.telegram.token')} kind="telegram_bot_token" updated={ch.telegram?.secret_updated ?? null} bind:value={typed.telegram} disabled={busy} onchange={() => afterSecret('telegram')} />
	<div>
		{@render field_('tg-chat', t('notify.telegram.chat_id'), '123456789', chat, (v) => (chat = v), '', 'numeric')}
		<div class="mt-2 flex flex-wrap items-center gap-x-3 gap-y-1">
			<button type="button" class="{btn} border border-line" disabled={!ch.telegram?.secret_updated} onclick={detect}><LocateFixed class="size-4" aria-hidden="true" />{t('notify.telegram.detect')}</button>
			<span class="text-sm text-muted">{t('notify.telegram.detect_hint')}</span>
		</div>
	</div>
	<details open={(ch.telegram?.status ?? 'unset') === 'unset'} class="rounded-lg border border-line">
		<summary class="flex min-h-11 cursor-pointer items-center gap-2 px-3 text-sm font-semibold"><Info class="size-4 text-acct" aria-hidden="true" />{t('notify.telegram.howto')}</summary>
		<ol class="list-decimal space-y-1.5 pb-3 pl-9 pr-3 text-sm text-muted">
			<li>{@render step('notify.telegram.howto1', { bot: 'BotFather', cmd: '/newbot' })}</li>
			<li>{t('notify.telegram.howto2')}</li>
			<li>{@render step('notify.telegram.howto3', { cmd: '/start' })}</li>
			<li>{@render step('notify.telegram.howto4', { detect: t('notify.telegram.detect') })}</li>
		</ol>
	</details>
{/snippet}

<svelte:document onvisibilitychange={syncPermission} />

<div class="flex flex-col gap-4">
	<section class="rounded-xl border border-line/60 bg-surface p-4 lg:p-5">
		<h2 class="text-[15px] font-semibold">{t('notify.events.title')}</h2>
		<p class="mt-1 text-sm text-muted">{t('notify.events.hint')}</p>
		<ul class="mt-3 flex flex-wrap gap-2">
			{#each KINDS as [Icon, key, tone] (key)}<li class="inline-flex min-h-9 items-center gap-1.5 rounded-full bg-surface2 px-3 text-sm"><span class={tone}><Icon class="size-4" aria-hidden="true" /></span>{t(key as 'notify.kind.report')}</li>{/each}
		</ul>
	</section>
	{@render frame('push', BellRing, t('notify.push.title'), t('notify.push.desc'), pushBody, false)}
	{@render frame('email', Mail, t('notify.email.title'), t('notify.email.desc'), emailBody, true)}
	{@render frame('telegram', Send, t('notify.telegram.title'), t('notify.telegram.desc'), telegramBody, true)}
	<section class="rounded-xl border border-line/60 bg-surface p-4 lg:p-5">
		<div class="flex items-center justify-between gap-4">
			<div class="min-w-0"><h2 class="text-[15px] font-semibold">{t('notify.entries.title')}</h2><p class="mt-1 text-sm text-muted">{t('notify.entries.desc')}</p></div>
			{@render sw(me.notify_entries, t('notify.entries.title'), false, setEntries)}
		</div>
		{#if entriesError}<p role="alert" class="mt-2 text-sm text-exp">{entriesError}</p>{/if}
	</section>
	<section class="rounded-xl border border-line/60 bg-surface p-4 lg:p-5">
		<div class="flex items-center justify-between gap-4">
			<div class="min-w-0"><h2 class="text-[15px] font-semibold">{t('notify.report.title')}</h2><p class="mt-1 text-sm text-muted">{t('notify.report.desc')}</p></div>
			{@render sw(me.monthly_report, t('notify.report.title'), emailStatus === 'unset', setReport)}
		</div>
		{#if emailStatus === 'unset'}
			<p class="mt-3 inline-flex items-center gap-1.5 text-sm text-muted"><Info class="size-4" aria-hidden="true" />{t('notify.report.needs_email')}</p>
		{:else if emailStatus === 'failing'}
			<p class="mt-3 inline-flex items-start gap-1.5 text-sm text-warn"><TriangleAlert class="mt-0.5 size-4 shrink-0" aria-hidden="true" />{t('notify.report.failing')}</p>
		{/if}
		{#if reportError}<p role="alert" class="mt-2 text-sm text-exp">{reportError}</p>{/if}
	</section>
</div>
