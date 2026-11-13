<script lang="ts">
	import { untrack } from 'svelte';
	import { client, codeOf, ok, type Schemas } from '#lib/api.ts';
	import { localInputNow } from '#lib/date.ts';
	import { parseKeypad } from '#lib/money.ts';
	import { errorText, t } from '#lib/i18n.svelte.ts';
	import Busy from '#lib/ui/Busy.svelte';

	let { accounts, timezone, edit, onclose, onsaved }: { accounts: Schemas['AccountOut'][]; timezone: string; edit?: { id: string; out?: Schemas['EntryOut']; inn?: Schemas['EntryOut'] }; onclose: () => void; onsaved: () => void | Promise<void> } = $props();

	let dialog: HTMLDialogElement;
	// Props only seed the form; later refreshes of the list must not reset what the user typed.
	// Shown exactly as stored (4 dp), only trailing zeros past 2 dp trimmed; only a changed amount is sent back.
	const shortAmount = (e?: Schemas['EntryOut']) => e?.amount.replace(/^-/, '').replace(/(\.\d{2}\d*?)0*$/, '$1') ?? '';
	const seed = untrack(() => ({ amount: shortAmount(edit?.out ?? edit?.inn), amountTo: shortAmount(edit?.inn), at: (edit?.out ?? edit?.inn)?.occurred_local ?? localInputNow(timezone) }));
	let from = $state(untrack(() => (edit ? (edit.out?.account_id ?? '') : (accounts[0]?.id ?? '')))),
		to = $state(untrack(() => (edit ? (edit.inn?.account_id ?? '') : (accounts[1]?.id ?? '')))),
		amount = $state(seed.amount),
		amountTo = $state(seed.amountTo),
		occurredAt = $state(seed.at),
		description = $state(untrack(() => (edit?.out ?? edit?.inn)?.description ?? '')),
		error = $state(''),
		saving = $state(false);
	const key = crypto.randomUUID();
	// Same rule for both amounts: something positive, not blank or zero.
	const norm = (v: string) => parseKeypad(v.trim(), 4);
	const positive = (v: string) => /[1-9]/.test(norm(v) ?? '0');
	const crossCurrency = $derived(edit ? !!edit.out && !!edit.inn && edit.out.currency !== edit.inn.currency : accounts.find((a) => a.id === from)?.currency !== accounts.find((a) => a.id === to)?.currency);

	$effect(() => dialog.showModal());

	async function save(event: SubmitEvent) {
		event.preventDefault();
		error = '';
		saving = true;
		try {
			if (edit) {
				const body = { amount: amount === seed.amount ? undefined : norm(amount)!, amount_to: crossCurrency && amountTo !== seed.amountTo ? norm(amountTo)! : undefined, description, ...(occurredAt === seed.at ? {} : { occurred_at: occurredAt, time_known: true }) };
				await ok(client.PATCH('/transfers/{id}', { params: { path: { id: edit.id } }, body }));
			} else await ok(client.POST('/transfers', { body: { from_account: from, to_account: to, amount: norm(amount)!, amount_to: crossCurrency ? norm(amountTo)! : undefined, occurred_at: occurredAt, description, idempotency_key: key } }));
			await onsaved();
			dialog.close();
		} catch (err) {
			error = errorText(codeOf(err));
		} finally {
			saving = false;
		}
	}
	const field = 'min-h-11 rounded border border-line bg-surface px-3';
</script>

<dialog bind:this={dialog} aria-labelledby="transfer-title" onclose={onclose} class="m-auto h-full w-full max-w-xl bg-surface p-0 text-ink shadow-xl backdrop:bg-black/40 sm:h-auto sm:max-h-[90vh] sm:rounded-xl">
	<form onsubmit={save} class="flex min-h-full flex-col gap-4 overflow-y-auto p-5 sm:min-h-0">
		<h2 id="transfer-title" class="text-xl font-bold">{edit ? t('transfer.edit') : t('transfer.title')}</h2>
		<label class="flex flex-col gap-1">{t('transfer.from')}<select class={field} required disabled={!!edit} bind:value={from}>{#each accounts as a (a.id)}<option value={a.id}>{a.name} · {a.currency}</option>{/each}</select></label>
		<label class="flex flex-col gap-1">{t('transfer.to')}<select class={field} required disabled={!!edit} bind:value={to}>{#each accounts as a (a.id)}<option value={a.id}>{a.name} · {a.currency}</option>{/each}</select></label>
		<label class="flex flex-col gap-1">{t('entries.amount')}<input class={field} type="text" inputmode="decimal" required bind:value={amount} /></label>
		{#if crossCurrency}<label class="flex flex-col gap-1">{t('transfer.amount_to')}<input class={field} type="text" inputmode="decimal" required bind:value={amountTo} /></label>{/if}
		<label class="flex flex-col gap-1">{t('entries.when')}<input class={field} type="datetime-local" required bind:value={occurredAt} /></label>
		<label class="flex flex-col gap-1">{t('entries.description')}<textarea class="min-h-20 rounded border border-line bg-surface p-3" maxlength="4096" bind:value={description}></textarea></label>
		{#if error}<p role="alert" class="text-exp">{error}</p>{/if}
		<div class="mt-auto flex flex-wrap justify-end gap-2">
			<button type="button" class="min-h-11 rounded border border-line px-4" onclick={() => dialog.close()}>{t('common.cancel')}</button>
			<button disabled={saving || (!edit && (!from || !to || from === to)) || !positive(amount) || (crossCurrency && !positive(amountTo))} aria-busy={saving} class="min-h-11 rounded bg-acc px-4 text-white disabled:opacity-50"><Busy busy={saving} label={t('common.saving')}>{t('common.save')}</Busy></button>
		</div>
	</form>
</dialog>
