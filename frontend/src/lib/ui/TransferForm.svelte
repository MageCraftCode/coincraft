<script lang="ts">
	import { untrack } from 'svelte';
	import { Check, RefreshCw, X } from '@lucide/svelte';
	import { client, codeOf, ok, type Schemas } from '#lib/api.ts';
	import { connectivity } from '#lib/connectivity.svelte.ts';
	import { dateLabel, localInputNow } from '#lib/date.ts';
	import { parseKeypad } from '#lib/money.ts';
	import { errorText, i18n, t } from '#lib/i18n.svelte.ts';
	import Busy from '#lib/ui/Busy.svelte';
	import AccountSelect from './AccountSelect.svelte';
	import AmountField from './AmountField.svelte';
	import DateTimeFields from './DateTimeFields.svelte';
	import Keypad from './Keypad.svelte';
	import { deleteButton, label, row, sheet } from './formStyles.ts';

	type Entry = Schemas['EntryOut'];
	let { accounts, timezone, edit, onclose, onsaved }: { accounts: Schemas['AccountOut'][]; timezone: string; edit?: { id: string; out?: Entry; inn?: Entry }; onclose: () => void; onsaved: () => void | Promise<void> } = $props();

	let dialog: HTMLDialogElement;
	// Props only seed the form; later refreshes of the list must not reset what the user typed.
	// Shown exactly as stored (4 dp), only trailing zeros past 2 dp trimmed; only a changed amount is sent back.
	const shortAmount = (e?: Entry) => e?.amount.replace(/^-/, '').replace(/(\.\d{2}\d*?)0*$/, '$1') ?? '';
	const seed = untrack(() => ({ amount: shortAmount(edit?.out ?? edit?.inn), amountTo: shortAmount(edit?.inn), at: (edit?.out ?? edit?.inn)?.occurred_local ?? localInputNow(timezone) }));
	const [seedDate = '', seedTime = ''] = seed.at.split('T');
	let from = $state(untrack(() => (edit ? (edit.out?.account_id ?? '') : (accounts[0]?.id ?? '')))),
		to = $state(untrack(() => (edit ? (edit.inn?.account_id ?? '') : (accounts[1]?.id ?? '')))),
		amount = $state(seed.amount),
		amountTo = $state(seed.amountTo),
		date = $state(seedDate),
		time = $state(seedTime),
		description = $state(untrack(() => (edit?.out ?? edit?.inn)?.description ?? '')),
		error = $state(''),
		saving = $state(false),
		deleting = $state(false),
		active = $state<'from' | 'to'>('from'),
		repeat = $state(false),
		repeatFreq = $state<'monthly' | 'weekly' | 'yearly'>('monthly'),
		repeatInterval = $state(1),
		repeatEnd = $state('');
	const key = crypto.randomUUID();
	// Same rule for both amounts: something positive, not blank or zero, at most 2 decimals as in the expense form;
	// only the stored text, left untouched, keeps its 4 (it is sent back unchanged, never rounded).
	const norm = (v: string, own: string) => parseKeypad(v.trim(), v === own ? 4 : 2);
	const positive = (v: string, own: string) => /[1-9]/.test(norm(v, own) ?? '0');
	const invalid = (v: string, own: string) => !!v.trim() && norm(v, own) === null;
	const account = (id?: string) => accounts.find((a) => a.id === id);
	const crossCurrency = $derived(edit ? !!edit.out && !!edit.inn && edit.out.currency !== edit.inn.currency : account(from)?.currency !== account(to)?.currency);
	const currency = $derived(edit ? ((edit.out ?? edit.inn)?.currency ?? '') : (account(from)?.currency ?? ''));
	const currencyTo = $derived(edit ? (edit.inn?.currency ?? '') : (account(to)?.currency ?? ''));
	const offlineMode = $derived(typeof navigator !== 'undefined' && (!navigator.onLine || connectivity.status === 'offline' || connectivity.status === 'serverUnavailable'));
	const busy = $derived(saving || deleting);

	// A repeating transfer sends the fixed amount; the received one is converted on each occurrence's day.
	const repeating = $derived(!edit && repeat);
	const repeatOk = $derived(!repeating || (Number.isInteger(repeatInterval) && repeatInterval >= 1 && repeatInterval <= 120));
	const dual = $derived(crossCurrency && !repeating);
	// The amount the keypad writes into.
	const target = $derived(dual ? active : 'from');
	const occurredAt = $derived(`${date}T${time}`);
	const canSave = $derived(!offlineMode && !busy && (!!edit || (!!from && !!to && from !== to)) && !!date && !!time && positive(amount, seed.amount) && (!dual || positive(amountTo, seed.amountTo)) && repeatOk);
	// The server deletes both legs through either one, so any leg in an account that is not view-only will do.
	const deleteLeg = $derived([edit?.out, edit?.inn].find((leg) => !!leg && (account(leg.account_id)?.access ?? 'view') !== 'view'));
	$effect(() => dialog.showModal());

	const press = (k: string) => (target === 'to' ? (amountTo += k) : (amount += k));
	const erase = () => (target === 'to' ? (amountTo = amountTo.slice(0, -1)) : (amount = amount.slice(0, -1)));
	// On a phone the error sits at the end of the scrolling column.
	const reveal = (node: HTMLElement) => node.scrollIntoView({ block: 'nearest' });

	async function save(event: SubmitEvent) {
		event.preventDefault();
		if (!canSave) return;
		error = '';
		saving = true;
		try {
			if (edit) {
				const changed = amount === seed.amount ? undefined : norm(amount, seed.amount)!;
				// With the source hidden the one amount shown is the received one; as `amount` it would rewrite the hidden leg.
				const body = { amount: edit.out ? changed : undefined, amount_to: !edit.out ? changed : crossCurrency && amountTo !== seed.amountTo ? norm(amountTo, seed.amountTo)! : undefined, description, ...(occurredAt === seed.at ? {} : { occurred_at: occurredAt, time_known: true }) };
				await ok(client.PATCH('/transfers/{id}', { params: { path: { id: edit.id } }, body }));
			} else if (repeating) {
				// The rule's first occurrence is the chosen day; the job writes both legs when it is due.
				await ok(client.POST('/rules', { body: { account_id: from, to_account_id: to, kind: 'transfer', amount: norm(amount, seed.amount)!, description, freq: repeatFreq, interval: repeatInterval, anchor: date, end_date: repeatEnd || null, idempotency_key: key } }));
			} else await ok(client.POST('/transfers', { body: { from_account: from, to_account: to, amount: norm(amount, seed.amount)!, amount_to: crossCurrency ? norm(amountTo, seed.amountTo)! : undefined, occurred_at: occurredAt, description, idempotency_key: key } }));
			await onsaved();
			dialog.close();
		} catch (err) {
			error = errorText(codeOf(err));
		} finally {
			saving = false;
		}
	}

	async function remove() {
		if (offlineMode || busy || !deleteLeg || !confirm(t('transfer.delete_confirm'))) return;
		error = '';
		deleting = true;
		try {
			await ok(client.DELETE('/entries/{id}', { params: { path: { id: deleteLeg.id } } }));
			await onsaved();
			dialog.close();
		} catch (err) {
			error = errorText(codeOf(err));
		} finally {
			deleting = false;
		}
	}
	const title = $derived(t(edit ? 'transfer.edit' : 'transfer.title'));
	const field = 'min-h-11 w-full rounded-lg bg-surface2 px-3';
</script>

{#snippet amountField(side: 'from' | 'to')}
	{@const on = target === side}
	{@const name = t(side === 'to' ? 'transfer.amount_to' : 'entries.amount')}
	{@const text = side === 'to' ? amountTo : amount}
	{@const own = side === 'to' ? seed.amountTo : seed.amount}
	<div>
		<p class="text-xs {on ? 'font-semibold text-acct' : 'text-muted'}" aria-hidden="true">{name}</p>
		<AmountField label={name} bind:value={() => text, (v) => (side === 'to' ? (amountTo = v) : (amount = v))} currency={side === 'to' ? currencyTo : currency} line={on ? 'border-b-2 border-acc pb-1.5' : 'mb-px border-b border-line pb-1.5'} tone={on ? 'text-acct' : 'text-ink'} small caret={on} invalid={invalid(text, own)} readonly={offlineMode} inputmode={repeating ? 'decimal' : 'none'} maxlength={20} onfocus={() => (active = side)} />
		{#if invalid(text, own)}<p class="mt-1 text-xs text-muted">{errorText('invalid_amount')}</p>{/if}
	</div>
{/snippet}

<dialog bind:this={dialog} aria-label={title} {onclose} class={sheet}>
	<form onsubmit={save} class="flex min-h-0 flex-1 flex-col">
		<header class="flex min-h-14 shrink-0 items-center gap-1 border-b border-line px-2">
			<button type="button" class="grid size-11 place-items-center rounded-lg" aria-label={t('entry.close')} onclick={() => dialog.close()}><X class="size-5" aria-hidden="true" /></button>
			<h2 class="mx-auto flex items-center gap-1.5 font-semibold"><span class="size-2.5 rounded-full bg-acc"></span>{title}</h2>
			<span class="size-11"></span>
		</header>
		{#if offlineMode}<p role="status" class="border-b border-line bg-surface2 px-4 py-2 text-sm text-muted">{t(edit ? 'offline.read_only' : 'offline.save_disabled')}</p>{/if}

		<div class="flex min-h-0 flex-1 flex-col lg:grid lg:grid-cols-[330px_1fr] lg:grid-rows-[auto_1fr]">
			<div class="lg:border-r lg:border-line lg:bg-surface">
				<div class="px-4 pb-2 pt-3 lg:px-5 lg:pt-6">
					{#if !crossCurrency}
						<AmountField label={t('entries.amount')} bind:value={amount} {currency} line="border-b-2 border-acc pb-2" tone="text-acct" invalid={invalid(amount, seed.amount)} readonly={offlineMode} inputmode={repeating ? 'decimal' : 'none'} maxlength={20} />
						<p class="mt-1.5 h-4 text-xs text-muted">{invalid(amount, seed.amount) ? errorText('invalid_amount') : t('entry.transfer_in', { currency })}</p>
					{:else}
						<div class="space-y-3">
							{@render amountField('from')}
							{#if !repeating}{@render amountField('to')}
							{:else}<div><p class="mb-1 text-xs text-muted">{t('transfer.amount_to')}</p><p class="flex items-start gap-2 rounded-lg border border-dashed border-line p-3 text-sm text-muted"><RefreshCw class="mt-0.5 size-4 shrink-0 text-acct" aria-hidden="true" />{t('transfer.amount_to_auto')}</p></div>{/if}
						</div>
					{/if}
					<textarea rows="1" maxlength="4096" aria-label={t('entries.description')} placeholder={t('entries.description')} readonly={offlineMode} class="{crossCurrency ? 'mt-3' : 'mt-5'} block field-sizing-content max-h-28 min-h-11 w-full resize-none rounded-lg bg-surface2 px-3 py-3 text-sm" bind:value={description}></textarea>
					{#if description.length >= 4046}<p class="num mt-1 text-right text-xs text-muted">{description.length}/4096</p>{/if}
				</div>
			</div>

			<div class="min-h-0 flex-1 overflow-y-auto lg:col-start-2 lg:row-span-2 lg:row-start-1">
				<fieldset disabled={offlineMode} class="min-w-0 space-y-4 px-4 py-3 lg:px-6 lg:py-5">
					<div class="space-y-4">
						<div><p class={label} aria-hidden="true">{t('transfer.from')}</p><AccountSelect label={t('transfer.from')} bind:value={from} {accounts} disabled={!!edit || offlineMode} /></div>
						<div><p class={label} aria-hidden="true">{t('transfer.to')}</p><AccountSelect label={t('transfer.to')} bind:value={to} {accounts} disabled={!!edit || offlineMode} /></div>
					</div>
					<div>
						<p class={label}>{t('entries.when')}</p>
						<DateTimeFields bind:date bind:time />
						{#if repeating}<p class="mt-1.5 text-xs text-muted">{t('transfer.first_occurrence')}</p>{/if}
					</div>
					{#if !edit}
						<div class="space-y-2">
							<label class={row}><input type="checkbox" aria-label={t('entry.repeat')} bind:checked={repeat} /><span class="flex-1">{t('entry.repeat')}</span><RefreshCw class="size-4 text-muted" aria-hidden="true" /></label>
							{#if repeat}
								<div class="grid grid-cols-2 gap-2">
									<label class="text-sm"><span class="mb-1 block text-xs text-muted">{t('entry.repeat_frequency')}</span><select aria-label={t('entry.repeat_frequency')} class={field} bind:value={repeatFreq}><option value="monthly">{t('entry.repeat_monthly')}</option><option value="weekly">{t('entry.repeat_weekly')}</option><option value="yearly">{t('entry.repeat_yearly')}</option></select></label>
									<label class="text-sm"><span class="mb-1 block text-xs text-muted">{t('entry.repeat_interval')}</span><input aria-label={t('entry.repeat_interval')} type="number" min="1" max="120" class="num {field}" bind:value={repeatInterval} /></label>
									<label class="col-span-2 text-sm"><span class="mb-1 block text-xs text-muted">{t('entry.repeat_end')}</span><input aria-label={t('entry.repeat_end')} type="date" class="num {field}" bind:value={repeatEnd} /></label>
								</div>
								<p class="rounded-lg bg-surface2 p-3 text-sm text-muted">{t('transfer.repeat_note', { date: dateLabel(date, i18n.lang) })}</p>
							{/if}
						</div>
					{/if}
					{#if deleteLeg && !offlineMode}<button type="button" class={deleteButton} disabled={busy} onclick={remove}>{t('common.delete')}</button>{/if}
					{#if error}<p role="alert" class="text-exp" use:reveal>{error}</p>{/if}
				</fieldset>
			</div>

			<div class="shrink-0 border-t border-line pt-3 lg:flex lg:flex-col lg:justify-end lg:border-r lg:border-t-0 lg:border-line lg:bg-surface">
				<div class="pb-4 {repeating ? 'hidden lg:block' : ''}"><Keypad kind="transfer" disabled={offlineMode || busy} saveDisabled={!canSave} {saving} onkey={press} ondelete={erase} /></div>
				{#if repeating}
					<div class="p-4 lg:hidden"><button disabled={!canSave} class="inline-flex min-h-12 w-full items-center justify-center gap-2 rounded-xl bg-acc font-semibold text-white disabled:opacity-50" aria-busy={saving}><Busy busy={saving} label={t('common.saving')}><Check class="size-5" aria-hidden="true" />{t('common.save')}</Busy></button></div>
				{/if}
			</div>
		</div>
	</form>
</dialog>
