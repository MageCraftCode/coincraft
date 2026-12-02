<script lang="ts">
	import ProviderReauth from '#lib/ui/ProviderReauth.svelte';
	import { tick } from 'svelte';
	import { Check, CircleAlert, CircleCheck, KeyRound, Lock, Mail, Pencil, Trash2, TriangleAlert, User, UserX, X } from '@lucide/svelte';
	import { client, codeOf, ok, type Schemas } from '#lib/api.ts';
	import { errorText, i18n, t } from '#lib/i18n.svelte.ts';
	import { me as profile } from '#lib/me.svelte.ts';
	import Busy from '#lib/ui/Busy.svelte';
	import { busyKey } from '#lib/busy.svelte.ts';
	import PurgeDialog from './PurgeDialog.svelte';
	const bz = busyKey();

	let { me, reload }: { me: Schemas['MeOut']; reload: () => Promise<void> } = $props();
	// Drafts start from the saved profile.
	// svelte-ignore state_referenced_locally
	let name = $state(me.display_name),
		nameMsg = $state(''),
		nameError = $state(''),
		pw = $state({ current: '', next: '', code: '' }),
		pwMsg = $state(''),
		pwError = $state(''),
		mail = $state({ next: '', again: '', password: '', code: '' }),
		mailError = $state(''),
		changedTo = $state('');
	let dialog: HTMLDialogElement;
	// The form exists only while the dialog is open, so its fields never clash with the password form's labels.
	let open = $state(false);

	async function saveName(e: SubmitEvent) {
		e.preventDefault();
		nameMsg = nameError = '';
		try {
			await ok(client.PATCH('/me', { body: { display_name: name } }));
			await reload();
			profile.display_name = name.trim();
			nameMsg = t('settings.saved');
		} catch (err) {
			nameError = errorText(codeOf(err));
		}
	}

	async function openEmail() {
		mail = { next: '', again: '', password: '', code: '' };
		mailError = '';
		open = true;
		await tick();
		dialog.showModal();
	}
	async function changeEmail(e: SubmitEvent) {
		e.preventDefault();
		mailError = '';
		if (mail.next.trim().toLowerCase() !== mail.again.trim().toLowerCase()) {
			mailError = t('profile.email.mismatch');
			return;
		}
		try {
			const m = await ok(client.PUT('/me/email', { body: { current_password: mail.password, new_email: mail.next, totp_code: me.totp_enabled ? mail.code : undefined } }));
			profile.email = m.email;
			changedTo = m.email;
			dialog.close();
			await reload();
		} catch (err) {
			mailError = errorText(codeOf(err));
		}
		// The password never stays in the field, whether the call worked or not.
		mail.password = '';
	}

	async function changePassword(e: SubmitEvent) {
		e.preventDefault();
		pwMsg = pwError = '';
		try {
			await client.PUT('/me/password', { body: { current: pw.current, new: pw.next, totp_code: !me.has_password && me.totp_enabled ? pw.code.trim() : undefined } });
			pwMsg = t('settings.password.changed');
			pw = { current: '', next: '', code: '' };
			if (!me.has_password) await reload();
		} catch (err) {
			pwError = errorText(codeOf(err));
		}
	}

	// Danger zone: what a purge would remove is fetched when its dialog opens, so the numbers are current.
	let purge = $state<{ mode: 'movements' | 'user'; counts: Schemas['PurgeCounts'] } | null>(null),
		purged = $state<Schemas['PurgeOut'] | null>(null),
		purgeError = $state('');
	async function openPurge(mode: 'movements' | 'user') {
		purgeError = '';
		try {
			purge = { mode, counts: await ok(client.GET('/me/purge')) };
		} catch (err) {
			purgeError = errorText(codeOf(err));
		}
	}

	const card = 'flex flex-col gap-4 rounded-xl border border-line/60 bg-surface p-4 lg:p-6';
	const input = 'min-h-11 rounded-lg border border-line bg-surface2 px-3';
	const btn = 'inline-flex min-h-11 items-center gap-2 self-start rounded-lg border border-line px-4 text-sm font-semibold';
	const tile = 'grid size-10 shrink-0 place-items-center rounded-lg bg-surface2 text-acct';
</script>

{#snippet head(Icon: typeof User, title: string, sub?: string)}
	<div class="flex items-start gap-3">
		<span class={tile}><Icon class="size-5" /></span>
		<div class="min-w-0">
			<h2 class="text-xl font-semibold">{title}</h2>
			{#if sub}<p class="mt-1 text-sm text-muted">{sub}</p>{/if}
		</div>
	</div>
{/snippet}

<div class="flex flex-col gap-4">
	<form onsubmit={(e) => bz.run('name', () => saveName(e))} class={card}>
		{@render head(User, t('profile.name'))}
		<div>
			<label for="profile-name" class="mb-1.5 block text-sm font-semibold">{t('profile.name.label')}</label>
			<input id="profile-name" class="{input} w-full" maxlength="60" autocomplete="name" bind:value={name} />
			<p class="mt-1.5 text-xs text-muted">{t('profile.name.hint')}</p>
		</div>
		<div class="flex items-center justify-between gap-3">
			<span class="num text-xs text-muted">{name.length} / 60</span>
			<button class="inline-flex min-h-11 items-center gap-2 rounded-lg bg-acc px-4 text-sm font-semibold text-white" aria-busy={bz.is('name')} disabled={bz.is('name')}><Busy busy={bz.is('name')} label={t('common.saving')}><Check class="size-4" />{t('common.save')}</Busy></button>
		</div>
		{#if nameMsg}<p role="status">{nameMsg}</p>{/if}
		{#if nameError}<p role="alert" class="text-exp">{nameError}</p>{/if}
	</form>

	<section class={card}>
		{@render head(Mail, t('profile.email'), t('profile.email.sub'))}
		<div class="flex flex-col justify-between gap-3 rounded-lg bg-surface2 px-3 py-2 sm:flex-row sm:items-center">
			<span class="min-w-0">
				<span class="block text-xs text-muted">{t('profile.email.current')}</span>
				<span class="block truncate font-semibold" data-testid="profile-email">{me.email}</span>
			</span>
			<button type="button" class="{btn} shrink-0 justify-center bg-surface" onclick={openEmail}><Pencil class="size-4" />{t('profile.email.change')}</button>
		</div>
	</section>

	<form onsubmit={(e) => bz.run('pw', () => changePassword(e))} class={card}>
		{@render head(Lock, t(me.has_password ? 'settings.password' : 'oidc.create_password'))}
		{#if me.has_password}<label class="flex flex-col gap-1 text-sm font-semibold">{t('settings.password.current')}<input class="{input} text-[15px] font-normal" type="password" autocomplete="current-password" required bind:value={pw.current} /></label>{:else}<ProviderReauth />{/if}
		{#if !me.has_password && me.totp_enabled}
			<label class="flex flex-col gap-1 text-sm font-semibold">{t('login.totp')}<input class={input} autocomplete="one-time-code" required bind:value={pw.code} /></label>
		{/if}
		<label class="flex flex-col gap-1 text-sm font-semibold">{t('settings.password.new')}<input class="{input} text-[15px] font-normal" type="password" autocomplete="new-password" minlength="12" placeholder={t('profile.password.hint')} required bind:value={pw.next} /></label>
		<button class={btn} aria-busy={bz.is('pw')} disabled={bz.is('pw')}><Busy busy={bz.is('pw')} label={t('common.working')}><KeyRound class="size-4" />{t(me.has_password ? 'settings.password.change' : 'oidc.create_password')}</Busy></button>
		{#if pwMsg}<p role="status">{pwMsg}</p>{/if}
		{#if pwError}<p role="alert" class="text-exp">{pwError}</p>{/if}
	</form>

	<section aria-labelledby="purge-zone" class="flex flex-col gap-4 rounded-xl border border-exp/60 bg-surface p-4 lg:p-6">
		<div class="flex items-start gap-3">
			<span class="grid size-10 shrink-0 place-items-center rounded-lg bg-exp/10 text-exp"><TriangleAlert class="size-5" /></span>
			<div class="min-w-0">
				<h2 id="purge-zone" class="text-xl font-semibold text-exp">{t('purge.zone.title')}</h2>
				<p class="mt-1 text-sm text-muted">{t('purge.zone.sub')}</p>
			</div>
		</div>
		{#each [['movements', 'purge.mov.title', 'purge.mov.desc', 'purge.mov.btn', Trash2], ['user', 'purge.user.title', 'purge.user.desc', 'purge.user.btn', UserX]] as const as [mode, title, desc, label, Icon] (mode)}
			<div class="flex flex-col justify-between gap-3 border-b border-exp/25 py-4 first:pt-0 last:border-0 last:pb-0 sm:flex-row sm:items-center">
				<div class="min-w-0">
					<p class="text-[15px] font-semibold">{t(title)}</p>
					<p class="mt-0.5 text-sm text-muted">{t(desc)}</p>
				</div>
				<button type="button" class="{btn} w-full shrink-0 justify-center border-exp text-exp sm:w-auto" onclick={() => openPurge(mode)}><Icon class="size-4" />{t(label)}</button>
			</div>
		{/each}
		{#if purgeError}<p role="alert" class="text-exp">{purgeError}</p>{/if}
	</section>
</div>

{#if purge}
	<PurgeDialog hasPassword={me.has_password} mode={purge.mode} counts={purge.counts} totp={me.totp_enabled} onclose={() => (purge = null)} ondone={(out) => (purged = out)} />
{/if}

{#if purged}
	<div role="status" class="fixed inset-x-4 bottom-4 z-50 flex items-start gap-3 rounded-xl border border-inc/50 bg-surface p-3 shadow-2xl sm:inset-x-auto sm:bottom-6 sm:right-6 sm:max-w-sm">
		<CircleCheck class="mt-0.5 size-5 shrink-0 text-inc" />
		<p class="min-w-0 flex-1 text-sm"><span class="block font-semibold">{t('purge.done.title')}</span>{t('purge.done.body', { movements: purged.movements.toLocaleString(i18n.lang), accounts: String(purged.accounts) })}</p>
		<button type="button" class="-m-2 grid size-11 place-items-center text-muted" aria-label={t('profile.close')} onclick={() => (purged = null)}><X class="size-4" /></button>
	</div>
{/if}

<dialog bind:this={dialog} onclose={() => (open = false)} aria-labelledby="profile-email-title" class="m-auto max-h-[calc(100dvh-2rem)] w-[min(100%-2rem,28rem)] rounded-xl border border-line/60 bg-surface p-0 text-ink shadow-2xl backdrop:bg-black/50">
	{#if open}
	<form onsubmit={(e) => bz.run('mail', () => changeEmail(e))} class="flex flex-col gap-4 p-5">
		<div class="flex items-start justify-between gap-3">
			<h3 id="profile-email-title" class="text-lg font-semibold">{t('profile.email.change')}</h3>
			<button type="button" class="-mr-2 -mt-2 grid size-11 place-items-center text-muted" aria-label={t('profile.close')} onclick={() => dialog.close()}><X class="size-5" /></button>
		</div>
		<label class="flex flex-col gap-1 text-sm font-semibold">{t('profile.email.new')}<input class="{input} text-[15px] font-normal" type="email" autocomplete="off" required bind:value={mail.next} /></label>
		<label class="flex flex-col gap-1 text-sm font-semibold">{t('profile.email.again')}<input class="{input} text-[15px] font-normal" type="email" autocomplete="off" required bind:value={mail.again} /></label>
		{#if me.has_password}<label class="flex flex-col gap-1 text-sm font-semibold">{t('settings.password.current')}<input class="{input} text-[15px] font-normal" type="password" autocomplete="current-password" required bind:value={mail.password} /></label>{:else}<ProviderReauth />{/if}
		{#if me.totp_enabled}
			<div>
				<label for="profile-totp" class="mb-1 block text-sm font-semibold">{t('profile.email.code')}</label>
				<input id="profile-totp" class="{input} num w-full text-[15px] tracking-widest" autocomplete="one-time-code" required bind:value={mail.code} />
				<p class="mt-1.5 text-xs text-muted">{t('profile.email.code.hint')}</p>
			</div>
		{/if}
		<div class="flex gap-3 rounded-xl border border-amber-500/50 bg-amber-500/10 p-3 text-sm">
			<TriangleAlert class="mt-0.5 size-5 shrink-0 text-amber-600 dark:text-amber-400" />
			<p>{t('profile.email.warn')}</p>
		</div>
		{#if mailError}<p role="alert" class="flex items-center gap-1.5 text-sm text-exp"><CircleAlert class="size-4 shrink-0" />{mailError}</p>{/if}
		<div class="flex flex-col-reverse gap-2 sm:flex-row sm:justify-end">
			<button type="button" class="{btn} justify-center self-stretch sm:self-auto" onclick={() => dialog.close()}>{t('common.cancel')}</button>
			<button class="inline-flex min-h-11 items-center justify-center rounded-lg bg-acc px-4 text-sm font-semibold text-white" aria-busy={bz.is('mail')} disabled={bz.is('mail')}><Busy busy={bz.is('mail')} label={t('common.working')}>{t('profile.email.submit')}</Busy></button>
		</div>
	</form>
	{/if}
</dialog>

{#if changedTo}
	<div role="status" class="fixed inset-x-4 bottom-4 z-50 flex items-start gap-3 rounded-xl border border-inc/50 bg-surface p-3 shadow-2xl sm:inset-x-auto sm:bottom-6 sm:right-6 sm:max-w-sm">
		<CircleCheck class="mt-0.5 size-5 shrink-0 text-inc" />
		<p class="min-w-0 flex-1 text-sm"><span class="block font-semibold">{t('profile.email.done')}</span>{t('profile.email.done.body', { email: changedTo })}</p>
		<button type="button" class="-m-2 grid size-11 place-items-center text-muted" aria-label={t('profile.close')} onclick={() => (changedTo = '')}><X class="size-4" /></button>
	</div>
{/if}
