<script lang="ts">
	import Busy from '#lib/ui/Busy.svelte';
	import { Trash2 } from '@lucide/svelte';
	import { untrack } from 'svelte';
	import { client, codeOf, ok, type Schemas } from '#lib/api.ts';
	import { errorText, t } from '#lib/i18n.svelte.ts';
	import CategoryGrid from './CategoryGrid.svelte';
	import PlanDialog from './PlanDialog.svelte';

	// Edit or delete a recurring rule: opened from a projected occurrence, which has no entry of its own.
	let { rule, categories, onsaved, onclose }: { rule: Schemas['RuleOut']; categories: Schemas['CategoryOut'][]; onsaved: () => void | Promise<void>; onclose: () => void } = $props();
	let amount = $state(untrack(() => rule.amount)),
		description = $state(untrack(() => rule.description)),
		categoryId = $state(untrack(() => rule.category_id ?? '')),
		freq = $state(untrack(() => rule.freq)),
		interval = $state(untrack(() => rule.interval)),
		endDate = $state(untrack(() => rule.end_date ?? '')),
		variable = $state(untrack(() => rule.variable)),
		confirming = $state(false),
		error = $state(''),
		busy = $state(false);
	const shown = $derived(categories.filter((c) => c.kind === rule.kind && !c.archived && !c.system));
	async function run(action: () => Promise<unknown>) {
		if (busy) return;
		busy = true;
		error = '';
		try {
			await action();
			await onsaved();
		} catch (err) {
			error = errorText(codeOf(err));
			busy = false;
		}
	}
	const transfer = $derived(rule.kind === 'transfer');
	const save = () => run(() => ok(client.PATCH('/rules/{id}', { params: { path: { id: rule.id } }, body: { amount, description, freq, interval, end_date: endDate || null, ...(transfer ? {} : { category_id: categoryId || null, variable }) } })));
	const remove = () => run(() => ok(client.DELETE('/rules/{id}', { params: { path: { id: rule.id } } })));
	const label = 'mb-2 text-xs font-semibold uppercase tracking-wide text-muted';
	const field = 'min-h-11 w-full rounded-lg bg-surface2 px-3';
</script>

<PlanDialog title={t(transfer ? 'rule.title_transfer' : 'rule.title')} {error} {onclose}>
	<p class="text-sm text-muted">{t('rule.intro')}</p>
	<label class="block text-sm"><span class={label}>{t('entries.amount')}</span><input aria-label={t('entries.amount')} inputmode="decimal" class="num {field}" bind:value={amount} /></label>
	{#if !transfer}<div><p class={label}>{t('entries.category')}</p><CategoryGrid categories={shown} bind:value={categoryId} /></div>{/if}
	<label class="block text-sm"><span class={label}>{t('entries.description')}</span><input aria-label={t('entries.description')} maxlength="500" class={field} bind:value={description} /></label>
	<div class="grid grid-cols-2 gap-2">
		<label class="text-sm"><span class="mb-1 block text-xs text-muted">{t('entry.repeat_frequency')}</span><select aria-label={t('entry.repeat_frequency')} class={field} bind:value={freq}><option value="monthly">{t('entry.repeat_monthly')}</option><option value="weekly">{t('entry.repeat_weekly')}</option><option value="yearly">{t('entry.repeat_yearly')}</option></select></label>
		<label class="text-sm"><span class="mb-1 block text-xs text-muted">{t('entry.repeat_interval')}</span><input aria-label={t('entry.repeat_interval')} type="number" min="1" max="120" class="num {field}" bind:value={interval} /></label>
		<label class="text-sm"><span class="mb-1 block text-xs text-muted">{t('entry.repeat_end')}</span><input aria-label={t('entry.repeat_end')} type="date" class="num {field}" bind:value={endDate} /></label>
		{#if !transfer}<label class="flex min-h-11 items-end gap-2 pb-2 text-sm"><input type="checkbox" aria-label={t('entry.repeat_variable')} bind:checked={variable} />{t('entry.repeat_variable')}</label>{/if}
	</div>
	{#if confirming}<p class="text-sm text-exp">{t('rule.delete_confirm')}</p>{/if}
	{#snippet actions()}
		<button type="button" disabled={busy} class="inline-flex min-h-11 items-center justify-center gap-2 rounded-lg bg-acc px-4 text-sm font-semibold text-white disabled:opacity-55" onclick={save} aria-busy={busy}><Busy busy={busy} label={t('common.saving')}>{t('common.save')}</Busy></button>
		{#if confirming}
			<button type="button" disabled={busy} class="inline-flex min-h-11 items-center justify-center gap-2 rounded-lg bg-expf px-4 text-sm font-semibold text-white disabled:opacity-55" onclick={remove}><Trash2 class="size-4" aria-hidden="true" />{t('rule.delete_yes')}</button>
		{:else}
			<button type="button" disabled={busy} class="inline-flex min-h-11 items-center justify-center gap-2 rounded-lg border border-exp px-4 text-sm font-semibold text-exp disabled:opacity-55" onclick={() => (confirming = true)}><Trash2 class="size-4" aria-hidden="true" />{t('rule.delete')}</button>
		{/if}
	{/snippet}
</PlanDialog>
