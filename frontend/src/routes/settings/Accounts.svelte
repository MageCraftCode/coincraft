<script lang="ts">
	import { Users } from '@lucide/svelte';
	import { client, codeOf, ok, type Schemas } from '#lib/api.ts';
	import { accountType, errorText, i18n, t } from '#lib/i18n.svelte.ts';
	import { formatMoney } from '#lib/money.ts';
	import Loader from '#lib/ui/Loader.svelte';
	import Busy from '#lib/ui/Busy.svelte';

	type Account = Schemas['AccountOut'];
	let accounts = $state<Account[]>([]),
		loading = $state(true),
		loadError = $state(''),
		formError = $state(''),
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
			accounts = await ok(client.GET('/accounts'));
		} catch (err) {
			loadError = errorText(codeOf(err));
		} finally {
			loading = false;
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
			accounts = await ok(client.GET('/accounts'));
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
	</div>
	{#if loadError}<p role="alert" class="text-exp">{loadError}</p>{/if}
	{#if loading}
		<Loader label={t('common.loading')} />
	{:else if !accounts.length}
		<p>{t('accounts.empty')}</p>
	{:else}
		<ul class="grid gap-3 sm:grid-cols-2">
			{#each accounts as account (account.id)}
				<li>
					<a href={`/accounts/${account.id}`} class:opacity-60={account.archived} class="block min-h-24 rounded-xl border border-line/60 bg-surface p-4 hover:border-acc">
						<div class="flex items-start justify-between gap-3">
							<span class="font-semibold">{account.name}</span>
							{#if account.shared}<Users role="img" aria-label={t('accounts.shared')} size={20} />{/if}
						</div>
						<p class="text-sm text-muted">{accountType(account.type)} · {account.currency}{account.archived ? ` · ${t('accounts.archived')}` : ''}</p>
						<p class="mt-2 text-lg font-semibold">{formatMoney(account.balance, account.currency, i18n.lang)}</p>
						{#if account.balance_limit}<p class="text-sm text-muted">{t('accounts.limit')}: {formatMoney(account.balance_limit, account.currency, i18n.lang)}</p>{/if}
					</a>
				</li>
			{/each}
		</ul>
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
