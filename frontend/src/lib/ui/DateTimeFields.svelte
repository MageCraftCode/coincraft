<script lang="ts">
	import { Calendar, Clock } from '@lucide/svelte';
	import { dateLabel } from '#lib/date.ts';
	import { i18n, t } from '#lib/i18n.svelte.ts';
	import { row } from './formStyles.ts';

	let { date = $bindable(), time = $bindable() }: { date: string; time: string } = $props();
	const pick = (e: Event) => (e.currentTarget as HTMLInputElement).showPicker?.();
</script>

<div class="grid grid-cols-2 gap-2">
	<label class="{row} relative focus-within:outline focus-within:outline-2 focus-within:outline-acct"><Calendar class="size-5 text-muted" aria-hidden="true" /><span class="num flex-1" aria-hidden="true">{dateLabel(date, i18n.lang)}</span><input type="date" required aria-label={t('entry.date')} class="absolute inset-0 size-full cursor-pointer opacity-0" onclick={pick} bind:value={date} /></label>
	<label class="{row} relative focus-within:outline focus-within:outline-2 focus-within:outline-acct"><Clock class="size-5 text-muted" aria-hidden="true" /><span class="num flex-1" aria-hidden="true">{time}</span><input type="time" required aria-label={t('entry.time')} class="absolute inset-0 size-full cursor-pointer opacity-0" onclick={pick} bind:value={time} /></label>
</div>
