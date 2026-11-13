<script lang="ts">
	import { tick, untrack } from 'svelte';
	import { BellRing, Calendar, Clock, Info, TriangleAlert, X } from '@lucide/svelte';
	import { client, ok, type Schemas } from '#lib/api.ts';
	import { localInputNow } from '#lib/date.ts';
	import { t } from '#lib/i18n.svelte.ts';
	import { isFuture, isValidLocal, localLabel, shortcutValue, type Choice } from '#lib/reminder.ts';

	let { occurredLocal, timezone, category, value = '', ondone, onclose }: { occurredLocal: string; timezone: string; category: string; value?: string; ondone: (value: string | null) => void; onclose: () => void } = $props();
	const initial = untrack(() => value || localInputNow(timezone));
	let choice = $state<Choice>(untrack(() => (value ? 'custom' : 'none'))),
		customDate = $state(initial.slice(0, 10)),
		customTime = $state(initial.slice(11, 16)),
		channels = $state<Schemas['ChannelOut'][]>([]);
	let sheet: HTMLDivElement;
	const now = $derived(localInputNow(timezone));
	const customLocal = $derived(`${customDate}T${customTime}`);
	const customValid = $derived(isValidLocal(customLocal) && isFuture(customLocal, now));
	const at = $derived(shortcutValue('at', occurredLocal));
	const dayBefore = $derived(shortcutValue('day_before', occurredLocal));
	const active = $derived(channels.filter((channel) => channel.status === 'ok').map((channel) => t(`reminder.channel.${channel.kind}` as 'reminder.channel.push' | 'reminder.channel.email' | 'reminder.channel.telegram')));
	const dateText = (local: string) => `${local.slice(8, 10)}/${local.slice(5, 7)}/${local.slice(2, 4)}`;
	const fromDateText = (text: string) => /^\d\d\/\d\d\/\d\d$/.test(text) ? `20${text.slice(6, 8)}-${text.slice(3, 5)}-${text.slice(0, 2)}` : '';
	const weekday = (local: string) => {
		const day = ['sun', 'mon', 'tue', 'wed', 'thu', 'fri', 'sat'][new Date(`${local.slice(0, 10)}T00:00:00Z`).getUTCDay()];
		return t(`reminder.weekday.${day}` as 'reminder.weekday.sun' | 'reminder.weekday.mon' | 'reminder.weekday.tue' | 'reminder.weekday.wed' | 'reminder.weekday.thu' | 'reminder.weekday.fri' | 'reminder.weekday.sat');
	};

	$effect(() => {
		Promise.all(['push', 'email', 'telegram'].map((kind) => ok(client.GET('/me/channels/{kind}', { params: { path: { kind } } }))))
			.then((result) => (channels = result))
			.catch(() => (channels = []));
	});
	$effect(() => {
		void tick().then(() => (sheet.querySelector<HTMLInputElement>('input[type="radio"]:checked:not(:disabled), input[type="radio"]:not(:disabled)')?.focus()));
	});

	function select(next: Choice) {
		if ((next === 'at' && !isFuture(at, now)) || (next === 'day_before' && !isFuture(dayBefore, now))) return;
		choice = next;
	}
	function done() {
		if (choice === 'custom' && !customValid) return;
		const next = choice === 'none' ? null : choice === 'custom' ? customLocal : choice === 'at' ? at : dayBefore;
		ondone(next);
	}
	function keydown(event: KeyboardEvent) {
		if (event.key === 'Escape') {
			event.preventDefault();
			event.stopPropagation();
			onclose();
			return;
		}
		if (event.key !== 'Tab') return;
		const focusable = [...sheet.querySelectorAll<HTMLElement>('button:not(:disabled), input:not(:disabled), a[href]')];
		const current = focusable.indexOf(document.activeElement as HTMLElement);
		if (event.shiftKey && current <= 0) {
			event.preventDefault();
			focusable.at(-1)?.focus();
		} else if (!event.shiftKey && current === focusable.length - 1) {
			event.preventDefault();
			focusable[0]?.focus();
		}
	}
	const radio = 'flex min-h-14 w-full items-center gap-3 px-3 text-left';
</script>

<div class="fixed inset-0 z-[60] flex items-end justify-center lg:items-center" role="presentation">
	<button type="button" class="absolute inset-0 bg-scrim" aria-label={t('common.cancel')} onclick={onclose}></button>
	<div bind:this={sheet} tabindex="-1" role="dialog" aria-modal="true" aria-label={t('reminder.title')} onkeydown={keydown} class="relative max-h-[92dvh] w-full overflow-y-auto rounded-t-2xl border border-line bg-surface shadow-2xl lg:w-[440px] lg:rounded-2xl">
		<span class="mx-auto mt-2 block h-1 w-10 rounded-full bg-line lg:hidden"></span>
		<header class="flex min-h-14 items-center border-b border-line pl-4 pr-1"><h2 class="flex-1 font-semibold">{t('reminder.title')}</h2><button type="button" class="grid size-11 place-items-center text-muted" aria-label={t('entry.close')} onclick={onclose}><X class="size-5" aria-hidden="true" /></button></header>
		<div role="radiogroup" aria-label={t('reminder.title')} class="space-y-2 p-4">
			<label class="{radio} rounded-xl border {choice === 'none' ? 'border-acc bg-acc/10' : 'border-line'}"><input type="radio" name="reminder" value="none" class="sr-only" checked={choice === 'none'} onchange={() => select('none')} /><span class="grid size-5 place-items-center rounded-full border-2 {choice === 'none' ? 'border-acc' : 'border-muted'}">{#if choice === 'none'}<span class="size-2.5 rounded-full bg-acc"></span>{/if}</span><span class="font-semibold">{t('reminder.none')}</span></label>
			{#each [{ choice: 'at' as const, title: t('reminder.at'), local: at }, { choice: 'day_before' as const, title: t('reminder.day_before'), local: dayBefore }] as option}
				{@const available = isFuture(option.local, now)}
				<label class="{radio} rounded-xl border {choice === option.choice ? 'border-acc bg-acc/10' : 'border-line'} {available ? '' : 'opacity-50'}"><input type="radio" name="reminder" value={option.choice} class="sr-only" checked={choice === option.choice} disabled={!available} onchange={() => select(option.choice)} /><span class="grid size-5 place-items-center rounded-full border-2 {choice === option.choice ? 'border-acc' : 'border-muted'}">{#if choice === option.choice}<span class="size-2.5 rounded-full bg-acc"></span>{/if}</span><span><span class="block font-semibold">{option.title}</span><span class="num block text-sm text-muted">{available ? `${weekday(option.local)} ${localLabel(option.local)}` : t('reminder.past', { when: localLabel(option.local) })}</span></span></label>
			{/each}
			<div class="rounded-xl border {choice === 'custom' ? 'border-acc bg-acc/10' : 'border-line'}">
				<label class={radio}><input type="radio" name="reminder" value="custom" class="sr-only" checked={choice === 'custom'} onchange={() => select('custom')} /><span class="grid size-5 place-items-center rounded-full border-2 {choice === 'custom' ? 'border-acc' : 'border-muted'}">{#if choice === 'custom'}<span class="size-2.5 rounded-full bg-acc"></span>{/if}</span><span><span class="block font-semibold">{t('reminder.custom')}</span>{#if choice !== 'custom'}<span class="block text-sm text-muted">{t('reminder.custom_hint')}</span>{/if}</span></label>
				{#if choice === 'custom'}
					<div class="grid grid-cols-2 gap-3 px-3 pb-3"><label><span class="mb-1.5 block text-xs font-semibold uppercase tracking-wide text-muted">{t('reminder.date')}</span><span class="flex min-h-11 items-center gap-2 rounded-lg border border-line bg-surface2 px-3"><Calendar class="size-4 text-muted" aria-hidden="true" /><input aria-label={t('reminder.date')} class="num min-w-0 flex-1 bg-transparent py-2 outline-none" value={dateText(customDate)} oninput={(event) => (customDate = fromDateText(event.currentTarget.value))} /></span></label><label><span class="mb-1.5 block text-xs font-semibold uppercase tracking-wide text-muted">{t('reminder.time')}</span><span class="flex min-h-11 items-center gap-2 rounded-lg border border-line bg-surface2 px-3"><Clock class="size-4 text-muted" aria-hidden="true" /><input aria-label={t('reminder.time')} class="num min-w-0 flex-1 bg-transparent py-2 outline-none" maxlength="5" bind:value={customTime} /></span></label></div>
					{#if !customValid}<p role="alert" class="mx-3 mb-3 text-sm text-exp">{t('reminder.past_error', { when: localLabel(now) })}</p>{:else}<p class="mx-3 mb-3 text-xs text-muted">{t('reminder.timezone', { timezone })}</p>{/if}
				{/if}
			</div>
		</div>
		<div class="px-4 pb-3">{#if active.length}<p class="flex gap-2 text-sm text-muted"><Info class="mt-0.5 size-4 shrink-0" aria-hidden="true" />{t('reminder.active_channels', { category, channels: active.join(', ') })}</p>{:else}<p class="flex gap-2 text-sm text-warn"><TriangleAlert class="mt-0.5 size-4 shrink-0" aria-hidden="true" /><span>{t('reminder.no_channels')} <a class="font-semibold underline" href="/settings?tab=notifications">{t('reminder.configure_channels')}</a></span></p>{/if}</div>
		<footer class="flex gap-2 border-t border-line p-4"><button type="button" class="min-h-11 flex-1 rounded border border-line px-4" onclick={onclose}>{t('common.cancel')}</button><button type="button" disabled={choice === 'custom' && !customValid} class="min-h-11 flex-1 rounded bg-acc px-4 font-semibold text-white disabled:opacity-50" onclick={done}>{t('reminder.done')}</button></footer>
	</div>
</div>
