<script lang="ts">
	import ProviderReauth from '#lib/ui/ProviderReauth.svelte';
	import { Info, ShieldCheck } from '@lucide/svelte';
	import { client, codeOf, ok, type Schemas } from '#lib/api.ts';
	import { errorText, i18n, t } from '#lib/i18n.svelte.ts';
	import Loader from '#lib/ui/Loader.svelte';

	let { totp, hasPassword }: { totp: boolean; hasPassword: boolean } = $props();
	let policy = $state<Schemas['PolicyOut'] | null>(null),
		error = $state(''),
		busy = $state(false),
		pending = $state<boolean | null>(null),
		password = $state(''),
		code = $state('');
	async function load() {
		try {
			policy = await ok(client.GET('/admin/policy'));
		} catch (err) {
			if (codeOf(err) !== 'unauthorized') error = errorText(codeOf(err));
		}
	}
	$effect(() => {
		void load();
	});
	// Changing the policy re-confirms the admin, like deleting a user does.
	async function confirm(e: SubmitEvent) {
		e.preventDefault();
		if (pending === null || busy) return;
		busy = true;
		error = '';
		try {
			policy = await ok(client.PUT('/admin/policy', { body: { require_2fa: pending, password, totp_code: totp ? code.trim() : undefined } }));
			pending = null;
		} catch (err) {
			if (codeOf(err) !== 'unauthorized') error = errorText(codeOf(err));
		}
		// The password never stays in the field, whether the call worked or not.
		password = code = '';
		busy = false;
	}
	const cancel = () => ((pending = null), (password = code = ''), (error = ''));
	const n = (v: number) => v.toLocaleString(i18n.lang);
	const badge = 'inline-flex shrink-0 items-center rounded-full px-2 py-0.5 text-xs font-semibold';
</script>

<section class="rounded-xl border border-line/60 bg-surface p-4 lg:p-6" aria-labelledby="pol-title">
	<div class="flex items-start gap-3">
		<span class="grid size-10 shrink-0 place-items-center rounded-lg bg-surface2 text-acct"><ShieldCheck class="size-5" aria-hidden="true" /></span>
		<div class="min-w-0 flex-1">
			<h2 id="pol-title" class="text-xl font-semibold">{t('pol.title')}</h2>
			<p class="mt-1 text-sm text-muted">{t('pol.sub')}</p>
		</div>
	</div>
	<div class="mt-4">
		{#if error}<p role="alert" class="mb-3 text-exp">{error}</p>{/if}
		{#if !policy && !error}<Loader label={t('common.loading')} />{/if}
		{#if policy}
			<div class="flex items-start justify-between gap-4 py-1">
				<div class="min-w-0">
					<p id="pol-req" class="text-[15px] font-semibold">{t('pol.req')}</p>
					<p class="mt-1 text-sm text-muted">{t('pol.req.d')}</p>
				</div>
				<button type="button" role="switch" aria-checked={policy.require_2fa} aria-labelledby="pol-req" disabled={busy || pending !== null} class="relative h-6 w-11 shrink-0 rounded-full disabled:opacity-60 {policy.require_2fa ? 'bg-incf' : 'border border-line bg-surface2'}" onclick={() => (pending = !policy!.require_2fa)}>
					<span class="absolute top-0.5 size-5 rounded-full bg-white shadow {policy.require_2fa ? 'right-0.5' : 'left-0.5'}"></span>
				</button>
			</div>
			{#if pending !== null}
				<form onsubmit={confirm} class="mt-4 space-y-3 rounded-xl border border-line p-3" aria-label={t('pol.confirm')}>
					<p class="text-sm font-semibold">{t(pending ? 'pol.confirm.on' : 'pol.confirm.off')}</p>
					<div>
						{#if hasPassword}<label for="pol-pw" class="mb-1.5 block text-sm font-semibold">{t('au.field.password')}</label>
						<input id="pol-pw" class="min-h-11 w-full rounded-lg border border-line bg-surface2 px-3 text-[15px]" type="password" autocomplete="current-password" required disabled={busy} bind:value={password} />{:else}<ProviderReauth />{/if}
					</div>
					{#if totp}
						<div>
							<label for="pol-code" class="mb-1.5 block text-sm font-semibold">{t('au.field.code')}</label>
							<input id="pol-code" class="num min-h-11 w-full rounded-lg border border-line bg-surface2 px-3 text-[15px] tracking-widest" autocomplete="one-time-code" required disabled={busy} bind:value={code} />
							<p class="mt-1.5 text-xs text-muted">{t('au.field.code.hint')}</p>
						</div>
					{/if}
					<div class="flex flex-col-reverse gap-2 sm:flex-row sm:justify-end">
						<button type="button" class="inline-flex min-h-11 items-center justify-center rounded-lg border border-line px-4 text-sm font-semibold" disabled={busy} onclick={cancel}>{t('common.cancel')}</button>
						<button class="inline-flex min-h-11 items-center justify-center rounded-lg bg-acc px-4 text-sm font-semibold text-white disabled:opacity-40" disabled={busy || (hasPassword && !password) || (totp && !code.trim())}>{t('pol.confirm')}</button>
					</div>
				</form>
			{/if}
			<div class="mt-4 rounded-xl bg-surface2 p-3">
				{#if policy.without_2fa.length}
					<p class="mb-2 text-sm font-semibold"><span class="num">{t('pol.today', { n: n(policy.without_2fa.length), total: n(policy.total_users) })}</span></p>
					<ul class="space-y-1.5 text-sm">
						{#each policy.without_2fa as u (u.id)}
							<li class="flex justify-between gap-3">
								<span class="min-w-0 break-all">{u.name} <span class="text-muted">· {u.disabled ? t('pol.disabled_tag') : u.email}</span></span>
								<span class="{badge} {u.disabled ? 'bg-surface text-muted' : 'bg-amber-500/15 text-amber-600 dark:text-amber-400'}">{t(u.disabled ? 'pol.later' : 'pol.must')}</span>
							</li>
						{/each}
					</ul>
				{:else}<p class="text-sm font-semibold">{t('pol.all_set')}</p>{/if}
			</div>
			<p class="mt-4 flex gap-2 rounded-lg bg-surface2 px-3 py-2 text-xs text-muted"><Info class="size-4 shrink-0" aria-hidden="true" /><span>{t('pol.note')}</span></p>
		{/if}
	</div>
</section>
