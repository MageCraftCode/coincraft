<script lang="ts">
	import { BellRing, CircleX, FileText, TriangleAlert, X } from '@lucide/svelte';
	import type { Schemas } from '#lib/api.ts';
	import { tick } from 'svelte';
	import { t, type Key } from '#lib/i18n.svelte.ts';
	import { dismissNotice, openNotice } from '#lib/notifications.svelte.ts';

	// `cards`: the Resumen look, one bordered card per notice; otherwise divided rows for the panel.
	let { items, cards = false }: { items: Schemas['NotificationOut'][]; cards?: boolean } = $props();

	// A dismissed row takes the focus with it: hand it to the next row, else the previous one, else the drawer itself.
	async function dismiss(e: MouseEvent, id: string) {
		const li = (e.currentTarget as HTMLElement).closest('li')!;
		const near = (li.nextElementSibling ?? li.previousElementSibling) as HTMLElement | null;
		const dialog = li.closest<HTMLElement>('[role=dialog]');
		const nextId = near?.querySelector<HTMLElement>('button')?.dataset.id;
		await dismissNotice(id).catch(() => {});
		await tick();
		const target = nextId && document.querySelector<HTMLElement>(`[data-id="${nextId}"]`);
		(target || dialog)?.focus();
	}

	// Each kind has its own icon, so colour is never the only cue.
	const KIND: Record<string, [typeof BellRing, string]> = {
		reminder: [BellRing, 'text-acct bg-acc/15'],
		account_below_limit: [TriangleAlert, 'text-warn bg-warn/15'],
		fx_failing: [TriangleAlert, 'text-warn bg-warn/15'],
		job_paused: [CircleX, 'text-exp bg-expf/15'],
		report_ready: [FileText, 'text-inc bg-incf/15']
	};
</script>

<ul class={cards ? 'space-y-2' : 'divide-y divide-line'}>
	{#each items as n (n.id)}
		{@const [Icon, tone] = KIND[n.kind] ?? KIND.reminder}
		<li class="flex items-start gap-3 py-2 pl-3 pr-1 {cards ? 'rounded-xl border border-line/60 bg-surface' : n.read ? '' : 'bg-surface2/60'}">
			<span class="mt-1 grid size-10 shrink-0 place-items-center rounded-lg {tone}"><Icon class="size-5" aria-hidden="true" /></span>
			<button type="button" data-id={n.id} class="min-h-11 min-w-0 flex-1 py-1 text-left" onclick={() => void openNotice(n)}>
				<span class="block text-[15px] {n.read ? 'font-medium text-muted' : 'font-semibold'}">
					{#if !n.read}{#if !cards}<span class="mr-1.5 inline-block size-2 rounded-full bg-acc align-middle"></span>{/if}<span class="sr-only">{t('bell.unread_sr')} </span>{/if}{n.text}
				</span>
				<span class="num mt-0.5 block text-xs text-muted">{n.when}</span>
				<span class="mt-1 block text-sm font-semibold text-acct">{t(`bell.act.${n.kind in KIND ? n.kind : 'reminder'}` as Key)}</span>
			</button>
			<button type="button" class="grid size-11 shrink-0 place-items-center rounded-lg text-muted hover:text-ink" aria-label={t('bell.dismiss', { text: n.text })} onclick={(e) => void dismiss(e, n.id)}><X class="size-5" aria-hidden="true" /></button>
		</li>
	{/each}
</ul>
