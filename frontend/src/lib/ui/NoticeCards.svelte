<script lang="ts">
	import { t } from '#lib/i18n.svelte.ts';
	import { loadNotices, notices, panel } from '#lib/notifications.svelte.ts';
	import { summary } from '#lib/summary.svelte.ts';
	import NoticeList from './NoticeList.svelte';

	const unread = $derived(notices.items.filter((n) => !n.read));
	// The summary's unread count changes whenever a notice arrives, is read or dismissed.
	$effect(() => {
		if (summary.data) void loadNotices();
	});
</script>

{#if unread.length}
	<section aria-label={t('bell.label')} class="mb-4">
		<NoticeList items={unread.slice(0, 2)} cards />
		{#if unread.length > 2}<button type="button" class="flex min-h-11 w-full items-center justify-center text-sm font-semibold text-acct" onclick={() => (panel.open = true)}>{t('bell.see_all', { n: String(unread.length) })}</button>{/if}
	</section>
{/if}
