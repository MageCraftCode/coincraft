<script lang="ts">
	import { Moon, Sun } from '@lucide/svelte';
	import { client, codeOf, ok, type Schemas } from '#lib/api.ts';
	import { errorText, i18n, setLang, t } from '#lib/i18n.svelte.ts';
	import { me as profile, setFabSide } from '#lib/me.svelte.ts';
	import { periodStart, setMonth, currentLabel, spanText } from '#lib/period.svelte.ts';
	import { applyTheme, type Theme } from '#lib/theme.ts';
	import { offlineProfile } from '#lib/offline/types.ts';
	import { optIntoOffline, optOutOfOffline, refreshRollingOffline } from '#lib/offline/repository.ts';
	import { offlineState } from '#lib/offline/state.svelte.ts';

	let { me, reload }: { me: Schemas['MeOut']; reload: () => Promise<void> } = $props();
	// Form drafts start from the saved profile.
	// svelte-ignore state_referenced_locally
	let timezone = $state(me.timezone),
		currency = $state(me.main_currency),
		startDay = $state(me.month_start_day),
		msg = $state(''),
		error = $state(''),
		offlineError = $state(''),
		offlineMessage = $state(''),
		offlineBusy = $state(false);
	let offlineInput: HTMLInputElement;
	// The saved zone may be missing from the browser's list (older ICU); keep it selectable.
	const zones = $derived([...new Set([...Intl.supportedValuesOf('timeZone'), me.timezone])]);
	// Live example under the field: the period of November 2026 for the chosen day.
	const example = $derived(spanText(periodStart('2026-11', startDay), periodStart('2026-12', startDay), i18n.lang));
	const theme = $derived(me.theme === 'light' ? 'light' : 'dark');
	const offlineEnabled = $derived(offlineState.userId === me.id && offlineState.enabled);

	async function patch(body: Schemas['MePatch']) {
		error = msg = '';
		const before = profile.monthStartDay;
		try {
			const m = await ok(client.PATCH('/me', { body }));
			profile.timezone = m.timezone;
			profile.monthStartDay = m.month_start_day;
			setFabSide(m.fab_side);
			// the viewed period follows the new rule: back to the one holding today
			if (m.month_start_day !== before) setMonth(currentLabel(m.timezone, m.month_start_day));
			await reload();
			msg = t('settings.saved');
			return m;
		} catch (err) {
			error = errorText(codeOf(err));
		}
	}
	// Language and theme apply at once; the two selects share the Save button.
	const pickLang = async (language: 'en' | 'es') => {
		if (await patch({ language })) setLang(language);
	};
	const pickTheme = async (th: Theme) => {
		if (await patch({ theme: th })) applyTheme(th);
	};
	const pickFab = (fab_side: 'left' | 'right') => patch({ fab_side });
	async function toggleOffline(enabled: boolean) {
		offlineError = offlineMessage = '';
		offlineBusy = true;
		try {
			if (enabled) {
				await optIntoOffline(me);
				offlineMessage = t('offline.enabled');
				if (navigator.onLine) void refreshRollingOffline(offlineProfile(me)).catch((storageError) => console.error('Offline download failed', storageError));
			} else {
				if (me.id) await optOutOfOffline(me.id);
				offlineMessage = t('offline.disabled');
			}
		} catch (err) {
			offlineError = t('offline.storage_error');
			console.error('Offline storage preference could not be saved', err);
		} finally {
			offlineBusy = false;
			offlineInput.checked = offlineEnabled;
		}
	}
	const save = (e: SubmitEvent) => {
		e.preventDefault();
		return patch({ timezone, main_currency: currency, month_start_day: startDay });
	};
	const seg = (on: boolean) => `inline-flex min-h-11 items-center gap-1.5 rounded-md px-4 ${on ? 'bg-surface font-semibold shadow-sm' : 'text-muted'}`;
	const row = 'flex flex-col justify-between gap-3 border-b border-line py-4 last:border-0 sm:flex-row sm:items-center';
	const sel = 'min-h-11 w-full rounded-lg border border-line bg-surface2 px-3 text-sm sm:w-64';
</script>

<div class="flex flex-col gap-6">
	<div class="rounded-xl border border-line/60 bg-surface px-4">
		<div class={row}>
			<div class="min-w-0"><p class="font-semibold">{t('settings.language')}</p><p class="mt-0.5 text-sm text-muted">{t('settings.language.hint')}</p></div>
			<div role="radiogroup" aria-label={t('settings.language')} class="inline-flex rounded-lg bg-surface2 p-1 text-sm font-medium">
				{#each [['es', 'Español'], ['en', 'English']] as const as [code, name] (code)}
					<button type="button" role="radio" aria-checked={i18n.lang === code} class={seg(i18n.lang === code)} onclick={() => pickLang(code)}>{name}</button>
				{/each}
			</div>
		</div>
		<div class={row}>
			<div class="min-w-0"><p class="font-semibold">{t('settings.theme')}</p><p class="mt-0.5 text-sm text-muted">{t('settings.theme.hint')}</p></div>
			<div role="radiogroup" aria-label={t('settings.theme')} class="inline-flex rounded-lg bg-surface2 p-1 text-sm font-medium">
				<button type="button" role="radio" aria-checked={theme === 'dark'} class={seg(theme === 'dark')} onclick={() => pickTheme('dark')}><Moon class="size-4" aria-hidden="true" />{t('settings.theme.dark')}</button>
				<button type="button" role="radio" aria-checked={theme === 'light'} class={seg(theme === 'light')} onclick={() => pickTheme('light')}><Sun class="size-4" aria-hidden="true" />{t('settings.theme.light')}</button>
			</div>
		</div>
		<div class={row}>
			<div class="min-w-0"><p class="font-semibold">{t('settings.fab_side')}</p><p class="mt-0.5 text-sm text-muted">{t('settings.fab_side.hint')}</p></div>
			<div role="radiogroup" aria-label={t('settings.fab_side')} class="inline-flex rounded-lg bg-surface2 p-1 text-sm font-medium">
				<button type="button" role="radio" aria-checked={profile.fabSide !== 'left'} class={seg(profile.fabSide !== 'left')} onclick={() => pickFab('right')}>{t('settings.fab_side.right')}</button>
				<button type="button" role="radio" aria-checked={profile.fabSide === 'left'} class={seg(profile.fabSide === 'left')} onclick={() => pickFab('left')}>{t('settings.fab_side.left')}</button>
			</div>
		</div>
	</div>
	<div class="rounded-xl border border-line/60 bg-surface px-4">
		<form id="prefs" onsubmit={save}>
			<label class={row}><span class="min-w-0"><span class="block font-semibold">{t('settings.timezone')}</span><span class="mt-0.5 block text-sm text-muted">{t('settings.timezone.hint')}</span></span>
				<select class={sel} bind:value={timezone}>{#each zones as z (z)}<option value={z}>{z}</option>{/each}</select>
			</label>
			<label class={row}><span class="min-w-0"><span class="block font-semibold">{t('settings.main_currency')}</span><span class="mt-0.5 block text-sm text-muted">{t('settings.main_currency.hint')}</span></span>
				<select class={sel} bind:value={currency}><option value="CRC">CRC</option><option value="USD">USD</option></select>
			</label>
			<label class={row}><span class="min-w-0"><span class="block font-semibold">{t('settings.month_start')}</span><span class="mt-0.5 block text-sm text-muted">{t('settings.month_start.hint')}</span>
				<span class="mt-2 block text-sm font-semibold" data-testid="month-start-help">{startDay === 1 ? t('settings.month_start.calendar') : t('settings.month_start.help', { day: String(startDay), end: String(startDay - 1) })}</span>
				<span class="mt-0.5 block text-xs text-muted">{t('settings.month_start.example', { range: example })}</span></span>
				<select class={sel} bind:value={startDay}>{#each Array.from({ length: 28 }, (_, i) => i + 1) as d (d)}<option value={d}>{d === 1 ? t('settings.month_start.calendar_option') : t('settings.month_start.option', { day: String(d) })}</option>{/each}</select>
			</label>
		</form>
	</div>
	<section class="rounded-xl border border-line/60 bg-surface p-4" aria-labelledby="offline-preference-title">
		<h2 id="offline-preference-title" class="font-semibold">{t('offline.preference_title')}</h2>
		<label class="mt-3 flex min-h-11 items-center gap-3">
			<input
				bind:this={offlineInput}
				type="checkbox"
				class="size-5 accent-acc"
				checked={offlineEnabled}
				disabled={offlineBusy || !me.id}
				aria-describedby="offline-disclosure"
				onchange={(event) => void toggleOffline(event.currentTarget.checked)}
			/>
			<span class="font-medium">{t('offline.enable')}</span>
		</label>
		<p id="offline-disclosure" class="mt-2 text-sm text-muted">{t('offline.disclosure')}</p>
		{#if offlineState.enabled && offlineState.userId === me.id}
			<p class="mt-2 text-sm text-muted">
				{t(offlineState.persistence === 'granted' ? 'offline.persisted' : offlineState.persistence === 'denied' ? 'offline.persistence_denied' : offlineState.persistence === 'unknown' ? 'offline.persistence_pending' : 'offline.persistence_unsupported')}
			</p>
		{/if}
		{#if offlineMessage}<p role="status" class="mt-2 text-sm text-muted">{offlineMessage}</p>{/if}
		{#if offlineError}<p role="alert" class="mt-2 text-sm text-exp">{offlineError}</p>{/if}
	</section>
	<div class="flex flex-wrap items-center justify-end gap-3">
		{#if msg}<p role="status" class="mr-auto text-sm text-muted">{msg}</p>{/if}
		{#if error}<p role="alert" class="mr-auto text-exp">{error}</p>{/if}
		<button type="button" class="inline-flex min-h-11 items-center rounded-lg border border-line px-4 text-sm font-semibold" onclick={() => ((timezone = me.timezone), (currency = me.main_currency), (startDay = me.month_start_day), (msg = error = ''))}>{t('common.discard')}</button>
		<button form="prefs" class="inline-flex min-h-11 items-center rounded-lg bg-acc px-4 text-sm font-semibold text-white">{t('common.save')}</button>
	</div>
	<div class="rounded-xl border border-line/60 bg-surface p-4">
		<p class="font-semibold">{t('settings.account')}</p>
		<p class="mt-1 break-all text-sm text-muted" data-testid="account-email">{me.email}{me.totp_enabled ? ` · ${t('settings.account.totp')}` : ''}</p>
	</div>
</div>
