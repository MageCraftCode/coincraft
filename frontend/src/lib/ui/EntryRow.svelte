<script lang="ts">
	import { ArrowLeftRight, CalendarClock, ChevronRight, CircleAlert, Paperclip, ReceiptText, Sparkles, Users } from '@lucide/svelte';
	import type { Schemas } from '#lib/api.ts';
	import { iconFor } from '#lib/categoryIcons.ts';
	import { i18n, t } from '#lib/i18n.svelte.ts';
	import { formatMoney, unsigned } from '#lib/money.ts';
	import InstallmentChip from './InstallmentChip.svelte';

	let { entry, category, transfer, attachment = false, href, onopen }: { entry: Schemas['EntryOut']; category?: Schemas['CategoryOut']; transfer?: string; attachment?: boolean; href?: string; onopen?: (e: Schemas['EntryOut']) => void } = $props();
	const isTransfer = $derived(entry.kind === 'transfer');
	const Icon = $derived(isTransfer ? ArrowLeftRight : iconFor(category?.icon));
	// A linked row (a budget's list) sits outside any day group and shares one category: description first, full date.
	const name = $derived(href && entry.description ? entry.description : isTransfer ? (transfer ?? t('lists.transfer')) : entry.category ? (entry.category.original && entry.category.owner ? `${entry.category.original} · ${entry.category.owner}` : entry.category.name) : t('entries.no_category'));
	const foreignCurrency = $derived(entry.currency !== entry.main_currency);
	// What was charged, when it was in another currency than the account's; the "≈" is dropped when it is the main currency (same figure).
	const charged = $derived(entry.original_amount && entry.original_currency ? formatMoney(entry.original_amount, entry.original_currency, i18n.lang) : '');
	const foreign = $derived(foreignCurrency && entry.amount_main != null && entry.original_currency !== entry.main_currency);
	const time = $derived(href ? entry.when : entry.time_known ? entry.when.split(' ')[1] : '');
	const freq = $derived(entry.projection?.freq);
</script>

<svelte:element this={href ? 'a' : 'button'} {href} type={href ? undefined : 'button'} role={href ? 'link' : 'button'} disabled={!href && !!entry.projection && !entry.rule_id} class="flex w-full items-start gap-3 px-4 py-3 text-left hover:bg-surface2 focus-visible:ring-2 focus-visible:ring-acc" onclick={() => onopen?.(entry)}>
	<span class="grid size-10 shrink-0 place-items-center rounded-full text-white" style="background:{isTransfer ? '#64748b' : (category?.color ?? '#64748b')}"><Icon class="size-5" aria-hidden="true" /></span>
	<span class="min-w-0 flex-1">
		<span class="flex flex-wrap items-center gap-x-1.5 gap-y-1">
			<span class="text-[15px] font-semibold {href ? 'line-clamp-2 break-words' : ''}">{name}</span>
			{#if entry.planned}<span class="inline-flex items-center gap-1 rounded-full bg-budf/15 px-2 py-0.5 text-xs font-medium text-bud"><CalendarClock class="size-3.5" aria-hidden="true" />{t('planning.planned')}</span>{/if}
			{#if freq}<span class="rounded-full bg-surface2 px-2 py-0.5 text-xs text-muted">{t(freq === 'weekly' ? 'entry.repeat_weekly' : freq === 'yearly' ? 'entry.repeat_yearly' : 'entry.repeat_monthly')}</span>{/if}
			{#if entry.projection?.variable}<span class="rounded-full bg-surface2 px-2 py-0.5 text-xs text-muted">{t('lists.variable')}</span>{/if}
			<InstallmentChip {entry} />
			{#each entry.tags as tag (tag.id)}<span class="rounded-full bg-surface2 px-2 py-0.5 text-xs text-muted">{tag.name}</span>{/each}
			{#if attachment}<span class="inline-flex text-muted"><Paperclip class="size-4" aria-hidden="true" /><span class="sr-only">{t('lists.attachment')}</span></span>{/if}
			{#if entry.shared}<span class="inline-flex text-muted"><Users class="size-4" aria-hidden="true" /><span class="sr-only">{t('entries.shared')}</span></span>{/if}
		</span>
		{#if entry.description && name !== entry.description}<span class="block truncate text-sm text-muted">{entry.description}</span>{/if}
		{#if charged}<span data-testid="entry-charged" class="mt-0.5 inline-flex items-center gap-1 rounded-full bg-surface2 px-2 py-0.5 text-xs text-muted"><ReceiptText class="size-3.5" aria-hidden="true" /><span class="num">{t('lists.charged', { amount: charged })}</span></span>{/if}
		{#if entry.planned || time}<span class="num block text-xs text-muted">{entry.planned ? entry.when : time}</span>{/if}
		{#if entry.review_state !== 'none'}
			<span class="mt-1 inline-flex items-center gap-1 rounded-full bg-budf/15 px-2 py-0.5 text-xs font-medium text-bud">
				{#if entry.review_state === 'guessed'}<Sparkles class="size-3.5" aria-hidden="true" />{t('lists.guessed')}{:else}<CircleAlert class="size-3.5" aria-hidden="true" />{t('lists.to_review')}{/if}
			</span>
		{/if}
	</span>
	<span class="shrink-0 text-right">
		<span class="num block font-semibold {entry.amount.startsWith('-') ? 'text-exp' : 'text-inc'}">{formatMoney(unsigned(entry.amount), entry.currency, i18n.lang)}</span>
		{#if foreign}<span class="num block text-xs text-muted">≈ {formatMoney(unsigned(entry.amount_main!), entry.main_currency, i18n.lang)}</span>{:else if foreignCurrency && entry.amount_main == null}<span class="block text-xs text-muted">{t('lists.no_rate')}</span>{/if}
	</span>
	{#if href}<ChevronRight class="mt-3 size-4 shrink-0 text-muted" aria-hidden="true" />{/if}
</svelte:element>
