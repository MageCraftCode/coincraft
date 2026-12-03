<script lang="ts">
	import ProviderReauth from '#lib/ui/ProviderReauth.svelte';
	import { onMount, tick } from 'svelte';
	import { CircleAlert, CircleCheck, Download, FileText, LockKeyhole, RotateCcw, TriangleAlert, X } from '@lucide/svelte';
	import { client, codeOf, ok } from '#lib/api.ts';
	import { errorText, t } from '#lib/i18n.svelte.ts';
	import Busy from '#lib/ui/Busy.svelte';
	import { busyKey } from '#lib/busy.svelte.ts';

	// Two steps in one dialog: confirm with password + authenticator code, then show the new codes once.
	let { hasPassword, email, left, ondone }: { hasPassword: boolean; email: string; left: number; ondone: () => void } = $props();
	const bz = busyKey();
	let dialog: HTMLDialogElement;
	let password = $state(''),
		code = $state(''),
		error = $state(''),
		codes = $state<string[]>([]),
		saved = $state(false),
		copied = $state(false);
	const input = 'min-h-11 w-full rounded-lg border border-line bg-surface2 px-3 text-[15px]';
	const btn = 'inline-flex min-h-11 items-center justify-center gap-2 rounded-lg border border-line px-4 text-sm font-semibold';
	const parts = (s: string) => s.split('**');

	onMount(async () => {
		await tick();
		dialog.showModal();
	});

	async function submit(e: SubmitEvent) {
		e.preventDefault();
		error = '';
		try {
			codes = (await ok(client.POST('/me/totp/recovery', { body: { password, totp_code: code.trim() } }))).recovery_codes;
		} catch (err) {
			error = errorText(codeOf(err));
		}
		// The password never stays in the field, whether the call worked or not.
		password = code = '';
	}
	async function copy() {
		await navigator.clipboard?.writeText(codes.join('\n'));
		copied = true;
	}
	function download() {
		const text = t('rc.file', { email, date: new Date().toISOString().slice(0, 10), codes: codes.join('\n') });
		const a = document.createElement('a');
		a.href = URL.createObjectURL(new Blob([text], { type: 'text/plain' }));
		a.download = 'coincraft-recovery-codes.txt';
		a.click();
		URL.revokeObjectURL(a.href);
	}
	// Closing before the codes are saved is blocked on purpose: they cannot be shown again.
	function cancel(e: Event) {
		if (codes.length && !saved) e.preventDefault();
	}
</script>

<dialog bind:this={dialog} oncancel={cancel} onclose={ondone} aria-labelledby="rc-title" class="m-auto max-h-[calc(100dvh-2rem)] w-[min(100%-2rem,32rem)] rounded-xl border border-line/60 bg-surface p-0 text-ink shadow-2xl backdrop:bg-black/50">
	{#if !codes.length}
		<form onsubmit={(e) => bz.run('go', () => submit(e))} class="flex flex-col gap-4 p-5">
			<div class="flex items-start justify-between gap-3">
				<div class="flex min-w-0 items-center gap-3">
					<span class="grid size-10 shrink-0 place-items-center rounded-full bg-acc/15 text-acct"><RotateCcw class="size-5" /></span>
					<h3 id="rc-title" class="text-lg font-semibold">{t('rc.regen.title')}</h3>
				</div>
				<button type="button" class="-mr-2 -mt-2 grid size-11 place-items-center text-muted" aria-label={t('profile.close')} disabled={bz.is('go')} onclick={() => dialog.close()}><X class="size-5" /></button>
			</div>
			<p class="text-sm">{#each parts(t('rc.regen.warn', { left: String(left) })) as part, i (i)}{#if i % 2}<span class="font-semibold">{part}</span>{:else}{part}{/if}{/each}</p>
			<div>
				{#if hasPassword}<label for="rc-pw" class="mb-1.5 block text-sm font-semibold">{t('rc.password')}</label>
				<input id="rc-pw" class={input} type="password" autocomplete="current-password" required disabled={bz.is('go')} bind:value={password} />{:else}<ProviderReauth />{/if}
			</div>
			<div>
				<label for="rc-code" class="mb-1.5 block text-sm font-semibold">{t('rc.code')}</label>
				<input id="rc-code" class="{input} num tracking-widest" inputmode="numeric" autocomplete="one-time-code" required disabled={bz.is('go')} bind:value={code} />
				<p class="mt-1.5 text-xs text-muted">{t('rc.code.hint')}</p>
			</div>
			{#if error}<p role="alert" class="flex items-center gap-1.5 text-sm text-exp"><CircleAlert class="size-4 shrink-0" />{error}</p>{/if}
			<div class="flex flex-col-reverse gap-2 sm:flex-row sm:justify-end">
				<button type="button" class={btn} disabled={bz.is('go')} onclick={() => dialog.close()}>{t('common.cancel')}</button>
				<button class="{btn} border-transparent bg-acc text-white disabled:cursor-not-allowed disabled:opacity-40" disabled={(hasPassword && !password) || !code.trim() || bz.is('go')} aria-busy={bz.is('go')}><Busy busy={bz.is('go')} label={t('common.working')}><RotateCcw class="size-4" />{t('rc.go')}</Busy></button>
			</div>
		</form>
	{:else}
		<div class="flex flex-col gap-4 p-5">
			<div class="flex items-center gap-3">
				<span class="grid size-10 shrink-0 place-items-center rounded-full bg-acc/15 text-acct"><LockKeyhole class="size-5" /></span>
				<h3 id="rc-title" class="text-lg font-semibold">{t('rc.codes.title')}</h3>
			</div>
			<div role="status" class="flex gap-3 rounded-xl border border-inc/50 bg-inc/10 p-3 text-sm">
				<CircleCheck class="mt-0.5 size-5 shrink-0 text-inc" />
				<p><span class="block font-semibold">{t('rc.codes.ok.title')}</span>{t('rc.codes.ok')}</p>
			</div>
			<ul class="num grid grid-cols-2 gap-2 rounded-xl bg-surface2 p-3 text-[15px] tracking-wide" data-testid="new-codes">
				{#each codes as c (c)}<li class="rounded-lg border border-line bg-surface px-3 py-2 text-center">{c}</li>{/each}
			</ul>
			<p class="flex gap-2 rounded-lg bg-amber-500/10 px-3 py-2 text-xs"><TriangleAlert class="size-4 shrink-0" /><span>{t('rc.codes.warn')}</span></p>
			<div class="grid gap-2 sm:grid-cols-2">
				<button type="button" class="{btn} bg-surface" onclick={copy}><FileText class="size-4" />{copied ? t('rc.copied') : t('rc.copy')}</button>
				<button type="button" class="{btn} bg-surface" onclick={download}><Download class="size-4" />{t('rc.download')}</button>
			</div>
			<label class="flex min-h-11 items-center gap-3 text-sm"><input type="checkbox" class="size-5 accent-[var(--acc)]" bind:checked={saved} />{t('rc.saved')}</label>
			<div class="flex sm:justify-end">
				<button type="button" class="{btn} w-full border-transparent bg-acc text-white disabled:cursor-not-allowed disabled:opacity-40 sm:w-auto" disabled={!saved} onclick={() => dialog.close()}><CircleCheck class="size-4" />{t('rc.done')}</button>
			</div>
		</div>
	{/if}
</dialog>
