<script lang="ts">
	import { Users } from '@lucide/svelte';
	import { client, codeOf, ok, type Schemas } from '#lib/api.ts';
	import { accountType, errorText, i18n, t } from '#lib/i18n.svelte.ts';
	import { formatMoney } from '#lib/money.ts';
	import Loader from '#lib/ui/Loader.svelte';
	import Busy from '#lib/ui/Busy.svelte';
	import SortableList from '#lib/ui/SortableList.svelte';

	type Account = Schemas['AccountOut'];
	// Last list the server confirmed: a refused save puts this back, even when saves overlap.
	let confirmed: Account[] = [],
		accounts = $state<Account[]>([]),
		loading = $state(true),
		loadError = $state(''),
		formError = $state(''),
		orderError = $state(''),
		saving = $state(false),
		name = $state(''),
		kind = $state('bank'),
		currency = $state('CRC'),
		initialBalance = $state('0'),
		balanceLimit = $state('');
	let dialog: HTMLDialogElement;

	$effect(() => {
		void load();
	});

	async function load() {
		try {
			accounts = confirmed = await ok(client.GET('/accounts'));
		} catch (err) {
			loadError = errorText(codeOf(err));
		} finally {
			loading = false;
		}
	}

	// Optimistic: show the new order now, put it back if the server refuses.
	async function reorder(next: Account[]) {
		accounts = next;
		orderError = '';
		try {
			await client.PUT('/accounts/order', { body: { ids: next.map((a) => a.id) } });
			confirmed = next;
		} catch (err) {
			accounts = confirmed;
			orderError = errorText(codeOf(err));
		}
	}

	function openNew() {
		name = '';
		kind = 'bank';
		currency = 'CRC';
		initialBalance = '0';
		balanceLimit = '';
		formError = '';
		dialog.showModal();
	}

	async function create(e: SubmitEvent) {
		e.preventDefault();
		formError = '';
		saving = true;
		try {
			await ok(
				client.POST('/accounts', {
					body: {
						name,
						type: kind,
						currency,
						initial_balance: initialBalance,
						...(balanceLimit ? { balance_limit: balanceLimit } : {})
					}
				})
			);
			accounts = confirmed = await ok(client.GET('/accounts'));
			dialog.close();
		} catch (err) {
			formError = errorText(codeOf(err));
		} finally {
			saving = false;
		}
	}
</script>

<div class="flex flex-col gap-4">
	<div class="flex items-center justify-between gap-3">
		<button class="min-h-11 rounded-lg bg-acc px-4 text-sm font-semibold text-white" onclick={openNew}>{t('accounts.new')}</button>
		<span class="text-right text-xs text-muted">{t('accounts.reorder_hint')}</span>
	</div>
	{#if loadError}<p role="alert" class="text-exp">{loadError}</p>{/if}
	{#if orderError}<p role="alert" class="text-exp">{orderError}</p>{/if}
	{#if loading}
		<Loader label={t('common.loading')} />
	{:else if !accounts.length}
		<p>{t('accounts.empty')}</p>
	{:else}
		<SortableList items={accounts} onreorder={reorder} listClass="gap-3" rowClass={() => 'min-h-24 rounded-xl border border-line/60 bg-surface p-2 pr-1'}>
			{#snippet children(account)}
				<a href={`/accounts/${account.id}`} class:opacity-60={account.archived} class="min-w-0 flex-1 rounded px-1 py-1 hover:text-acc">
					<span class="flex items-start justify-between gap-3">
						<span class="font-semibold">{account.name}</span>
						{#if account.shared}<Users role="img" aria-label={t('accounts.shared')} size={20} />{/if}
					</span>
					<span class="block text-sm text-muted">{accountType(account.type)} · {account.currency}{account.archived ? ` · ${t('accounts.archived')}` : ''}</span>
					<span class="mt-2 block text-lg font-semibold">{formatMoney(account.balance, account.currency, i18n.lang)}</span>
					{#if account.balance_limit}<span class="block text-sm text-muted">{t('accounts.limit')}: {formatMoney(account.balance_limit, account.currency, i18n.lang)}</span>{/if}
				</a>
			{/snippet}
		</SortableList>
	{/if}
</div>

<dialog bind:this={dialog} class="m-auto w-[min(100%-2rem,28rem)] rounded-xl p-0 shadow-xl backdrop:bg-black/40">
	<form method="dialog" onsubmit={create} class="flex flex-col gap-4 p-5">
		<h2 class="text-xl font-bold">{t('accounts.new')}</h2>
		<label class="flex flex-col gap-1">{t('common.name')}<input class="min-h-11 rounded border px-3" maxlength="100" bind:value={name} /></label>
		<label class="flex flex-col gap-1">{t('accounts.type')}<select class="min-h-11 rounded border px-3" bind:value={kind}><option value="cash">{t('accounts.type.cash')}</option><option value="bank">{t('accounts.type.bank')}</option><option value="card">{t('accounts.type.card')}</option><option value="savings">{t('accounts.type.savings')}</option><option value="other">{t('accounts.type.other')}</option></select></label>
		<label class="flex flex-col gap-1">{t('accounts.currency')}<select class="min-h-11 rounded border px-3" bind:value={currency}><option value="CRC">CRC</option><option value="USD">USD</option><option value="EUR">EUR</option></select></label>
		<label class="flex flex-col gap-1">{t('accounts.initial_balance')}<input class="min-h-11 rounded border px-3" inputmode="decimal" bind:value={initialBalance} /></label>
		<label class="flex flex-col gap-1">{t('accounts.limit')}<input class="min-h-11 rounded border px-3" inputmode="decimal" bind:value={balanceLimit} /></label>
		{#if formError}<p role="alert" class="text-exp">{formError}</p>{/if}
		<div class="flex justify-end gap-2">
			<button type="button" class="min-h-11 rounded border px-4" onclick={() => dialog.close()}>{t('common.cancel')}</button>
			<button disabled={saving} aria-busy={saving} class="min-h-11 rounded-lg bg-acc px-4 text-white disabled:opacity-50"><Busy busy={saving} label={t('common.saving')}>{t('common.save')}</Busy></button>
		</div>
	</form>
</dialog>
