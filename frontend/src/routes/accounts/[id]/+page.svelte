<script lang="ts">
	import Busy from '#lib/ui/Busy.svelte';
	import Loader from '#lib/ui/Loader.svelte';
	import Shell from '#lib/ui/Shell.svelte';
	import { page } from '$app/state';
	import { goto } from '$app/navigation';
	import { client, codeOf, ok, type Schemas } from '#lib/api.ts';
	import { accountType, errorText, i18n, setLang, t } from '#lib/i18n.svelte.ts';
	import { formatMoney, fromUnits, units } from '#lib/money.ts';
	import { CircleAlert, CircleCheck, Info, Mail, Trash2, TriangleAlert, X } from '@lucide/svelte';
	import PurgeDialog from '../../settings/PurgeDialog.svelte';

	type Account = Schemas['AccountOut'];
	type Share = Schemas['ShareOut'];
	let account = $state<Account | null>(null),
		shares = $state<Share[]>([]),
		loading = $state(true),
		error = $state(''),
		saving = $state(false),
		name = $state(''),
		kind = $state('bank'),
		initialBalance = $state('0'),
		balanceLimit = $state(''),
		archived = $state(false),
		shareEmail = $state(''),
		sharePermission = $state('view'),
		currentBalance = $state(''),
		adjustNote = $state(''),
		adjustKey = $state(crypto.randomUUID()), // one per opening, renewed after a successful adjust: a retry never books twice
		last4 = $state(''),
		bank = $state(''),
		banks = $state<Schemas['BankChoice'][]>([]),
		last4Error = $state('');

	const mailTypes = ['card', 'bank', 'savings'];
	const amountRe = /^-?\d+(\.\d{1,4})?$/;
	let keyTarget = ''; // target the current adjustKey was sent for
	// "1000" equals "1000.0000": compared as exact units, never as numbers.
	const differs = (a: string, b: string) => (amountRe.test(a) && amountRe.test(b) ? units(a) !== units(b) : a !== b);
	const dirty = $derived(!!account && differs(currentBalance, account.balance));
	// Exact BigInt difference; hidden when the saldo inicial changed too (the backend decides that final balance).
	const preview = $derived.by(() => {
		if (!account || !dirty || initialBalance !== account.initial_balance || !amountRe.test(currentBalance)) return '';
		const d = units(currentBalance) - units(account.balance);
		return d === 0n ? '' : (d > 0n ? '+' : '') + formatMoney(fromUnits(d), account.currency, i18n.lang);
	});

	$effect(() => {
		if (page.params.id) void load(page.params.id);
	});

	async function load(id: string) {
		loading = true;
		error = '';
		try {
			setLang((await ok(client.GET('/me'))).language);
			account = (await ok(client.GET('/accounts'))).find((row) => row.id === id) ?? null;
			if (!account) throw new Error('not_found');
			name = account.name;
			kind = account.type;
			initialBalance = account.initial_balance;
			balanceLimit = account.balance_limit ?? '';
			archived = account.archived;
			currentBalance = account.balance;
			last4 = account.last4 ?? '';
			bank = account.bank ?? '';
			if (account.access === 'owner') banks = (await ok(client.GET('/bank-import/banks'))).available;
			shares = account.access === 'owner' ? await ok(client.GET('/accounts/{id}/shares', { params: { path: { id } } })) : [];
			if (account.access === 'owner') await loadPurge(id);
		} catch (err) {
			error = err instanceof Error && err.message === 'not_found' ? errorText('not_found') : errorText(codeOf(err));
		} finally {
			loading = false;
		}
	}

	async function save(e: SubmitEvent) {
		e.preventDefault();
		if (!account || saving) return;
		error = last4Error = '';
		const mail = mailTypes.includes(kind);
		if (mail && last4 && !/^\d{4}$/.test(last4)) {
			last4Error = errorText('invalid_last4');
			document.getElementById('last4')?.focus();
			return;
		}
		// Judged before the PATCH: it replaces `account`, and an initial-balance change alone must not be reverted by an adjustment.
		const edited = dirty;
		saving = true;
		try {
			account = await ok(
				client.PATCH('/accounts/{id}', {
					params: { path: { id: account.id } },
					body: {
						name,
						type: kind,
						initial_balance: initialBalance,
						balance_limit: balanceLimit || null,
						archived,
						last4: mail && last4 ? last4 : null,
						bank: mail && last4 && bank ? bank : null
					}
				})
			);
			if (edited && differs(currentBalance, account.balance)) {
				// The backend replays a known key and ignores the new target: a changed target needs a fresh key.
				if (keyTarget && differs(currentBalance, keyTarget)) adjustKey = crypto.randomUUID();
				keyTarget = currentBalance;
				const out = await ok(
					client.POST('/accounts/{id}/adjust', {
						params: { path: { id: account.id } },
						body: { target_balance: currentBalance, note: adjustNote || null, idempotency_key: adjustKey }
					})
				);
				account = { ...account, balance: out.balance };
				adjustKey = crypto.randomUUID();
				keyTarget = '';
				adjustNote = '';
			}
			currentBalance = account.balance;
		} catch (err) {
			const code = codeOf(err);
			if (code === 'last4_in_use' || code === 'invalid_last4') last4Error = errorText(code);
			else error = errorText(code);
		} finally {
			saving = false;
		}
	}

	async function removeAccount() {
		if (!account || !confirm(t('accounts.delete_confirm'))) return;
		error = '';
		try {
			await client.DELETE('/accounts/{id}', { params: { path: { id: account.id } } });
			await goto('/settings?tab=accounts');
		} catch (err) {
			error = errorText(codeOf(err));
		}
	}

	// Danger zone (owner only): this account's counts and the 2FA flag, loaded with the page.
	let purge = $state<{ counts: Schemas['PurgeCounts']; account: Schemas['OwnedAccount']; totp: boolean; hasPassword: boolean } | null>(null),
		purging = $state(false),
		purged = $state<Schemas['PurgeOut'] | null>(null);
	async function loadPurge(id: string) {
		const [counts, me] = await Promise.all([ok(client.GET('/me/purge')), ok(client.GET('/me'))]);
		const row = counts.owned.find((a) => a.id === id);
		purge = row ? { counts, account: row, totp: me.totp_enabled, hasPassword: me.has_password } : null;
	}
	async function purgedDone(out: Schemas['PurgeOut']) {
		purged = out;
		if (account) await load(account.id);
	}

	async function addShare(e: SubmitEvent) {
		e.preventDefault();
		if (!account) return;
		error = '';
		try {
			await client.PUT('/accounts/{id}/shares', { params: { path: { id: account.id } }, body: { email: shareEmail, permission: sharePermission } });
			shareEmail = '';
			shares = await ok(client.GET('/accounts/{id}/shares', { params: { path: { id: account.id } } }));
		} catch (err) {
			error = errorText(codeOf(err));
		}
	}

	async function setPermission(share: Share, select: HTMLSelectElement) {
		if (!account) return;
		const previous = share.permission;
		const permission = select.value;
		error = '';
		select.disabled = true;
		try {
			await client.PUT('/accounts/{id}/shares', { params: { path: { id: account.id } }, body: { email: share.email, permission } });
			share.permission = permission;
		} catch (err) {
			select.value = previous;
			error = errorText(codeOf(err));
		} finally {
			select.disabled = false;
		}
	}

	async function removeShare(share: Share) {
		if (!account) return;
		error = '';
		try {
			await client.DELETE('/accounts/{id}/shares/{user_id}', { params: { path: { id: account.id, user_id: share.user_id } } });
			shares = shares.filter((row) => row.user_id !== share.user_id);
		} catch (err) {
			error = errorText(codeOf(err));
		}
	}
</script>

<Shell title={account?.name ?? t('accounts.title')}>
<div class="mx-auto flex max-w-2xl flex-col gap-5 p-4">
	<a class="self-start underline" href="/settings?tab=accounts">← {t('accounts.back')}</a>
	{#if loading}
		<Loader size="lg" label={t('common.loading')} />
	{:else if account}
		<div class="flex items-start justify-between gap-3">
			<h2 class="min-w-0 break-words text-2xl font-bold">{account.name}</h2>
			<p class="shrink-0 text-lg font-semibold">{formatMoney(account.balance, account.currency, i18n.lang)}</p>
		</div>
		{#if error}<p role="alert" class="text-exp">{error}</p>{/if}
		{#if account.access === 'owner'}
			<form onsubmit={save} class="flex flex-col gap-4 rounded-xl border border-line/60 bg-surface p-4">
				<label class="flex flex-col gap-1">{t('common.name')}<input class="min-h-11 rounded border px-3" maxlength="100" bind:value={name} /></label>
				<label class="flex flex-col gap-1">{t('accounts.type')}<select class="min-h-11 rounded border px-3" bind:value={kind}><option value="cash">{t('accounts.type.cash')}</option><option value="bank">{t('accounts.type.bank')}</option><option value="card">{t('accounts.type.card')}</option><option value="savings">{t('accounts.type.savings')}</option><option value="other">{t('accounts.type.other')}</option></select></label>
				<label class="flex flex-col gap-1">{t('accounts.currency')}<select class="min-h-11 rounded border bg-surface2 px-3" disabled value={account.currency}><option>{account.currency}</option></select></label>
				<label class="flex flex-col gap-1">{t('accounts.initial_balance')}<input class="min-h-11 rounded border px-3" inputmode="decimal" bind:value={initialBalance} /></label>
					<div class="flex flex-col gap-2">
						<label class="flex flex-col gap-1">{t('accounts.current_balance')}<input class="min-h-11 rounded border px-3 {dirty ? 'border-acc ring-1 ring-acc' : ''}" inputmode="decimal" bind:value={currentBalance} /></label>
						{#if dirty}
							{#if preview}<p role="status" class="rounded-lg bg-surface2 px-3 py-2 text-sm">{t('accounts.adjust_preview', { amount: preview })}</p>{/if}
							<label class="flex flex-col gap-1">{t('accounts.adjust_note')}<input class="min-h-11 rounded border px-3" maxlength="200" bind:value={adjustNote} /></label>
						{/if}
					</div>
				<label class="flex flex-col gap-1">{t('accounts.limit')}<input class="min-h-11 rounded border px-3" inputmode="decimal" bind:value={balanceLimit} /></label>
				<label class="flex min-h-11 items-center gap-3"><input type="checkbox" bind:checked={archived} />{t('accounts.archived')}</label>
					{#if mailTypes.includes(kind)}
						<fieldset class="flex flex-col gap-3 border-t border-line pt-4">
							<div class="flex items-center gap-2"><span class="grid size-8 shrink-0 place-items-center rounded-lg bg-surface2"><Mail class="size-4" /></span><h3 class="text-base font-semibold">{t('accounts.mail')}</h3></div>
							<div>
								<label class="block" for="last4">{kind === 'card' ? t('accounts.last4_card') : t('accounts.last4_iban')}</label>
								<input id="last4" class="mt-1 min-h-11 w-full rounded border px-3 tracking-widest sm:max-w-40 {last4Error ? 'border-exp ring-1 ring-exp' : ''}" inputmode="numeric" maxlength="4" placeholder="0000" aria-invalid={last4Error ? 'true' : undefined} aria-describedby={last4Error ? 'last4-err' : 'last4-help'} bind:value={last4} oninput={() => (last4Error = '')} />
								{#if last4Error}<p id="last4-err" role="alert" class="mt-1.5 flex items-start gap-1.5 text-sm text-exp"><CircleAlert class="mt-0.5 size-4 shrink-0" /><span>{last4Error}</span></p>{/if}
							</div>
							<label class="flex flex-col gap-1">{t('accounts.bank')}<select class="min-h-11 rounded border px-3 disabled:opacity-60" disabled={!last4} bind:value={bank}><option value="">{t('accounts.bank_none')}</option>{#each banks as b (b.bank)}<option value={b.bank}>{b.label}</option>{/each}{#if account.bank && !banks.some((b) => b.bank === account?.bank)}<option value={account.bank}>{account.bank}</option>{/if}</select></label>
							<p id="last4-help" class="flex items-start gap-2 text-xs text-muted"><Info class="mt-px size-4 shrink-0" /><span>{t('accounts.mail_help')}</span></p>
						</fieldset>
					{/if}
				<div class="flex flex-wrap justify-between gap-2">
					<button type="button" class="min-h-11 rounded border border-exp px-4 text-exp" onclick={removeAccount}>{t('accounts.delete')}</button>
					<button disabled={saving} class="min-h-11 rounded-lg bg-acc px-4 text-white disabled:opacity-50" aria-busy={saving}><Busy busy={saving} label={t('common.saving')}>{t('common.save')}</Busy></button>
				</div>
			</form>

			<section class="flex flex-col gap-3 rounded-xl border border-line/60 bg-surface p-4">
				<h2 class="text-xl font-bold">{t('sharing.title')}</h2>
				<form onsubmit={addShare} class="grid gap-3 sm:grid-cols-[1fr_auto_auto] sm:items-end">
					<label class="flex flex-col gap-1">{t('sharing.email')}<input class="min-h-11 rounded border px-3" type="email" bind:value={shareEmail} /></label>
					<label class="flex flex-col gap-1">{t('sharing.permission')}<select class="min-h-11 rounded border px-3" bind:value={sharePermission}><option value="view">{t('sharing.view')}</option><option value="edit">{t('sharing.edit')}</option></select></label>
					<button class="min-h-11 rounded-lg bg-acc px-4 text-white">{t('sharing.add')}</button>
				</form>
				{#if shares.length}
					<ul>
						{#each shares as share (share.user_id)}
							<li class="flex flex-wrap items-center gap-2 border-t py-3">
								<span class="min-w-0 flex-1 break-all">{share.email}</span>
								<select class="min-h-11 rounded border px-2" aria-label={t('sharing.permission_named', { email: share.email })} value={share.permission} onchange={(e) => setPermission(share, e.currentTarget)}><option value="view">{t('sharing.view')}</option><option value="edit">{t('sharing.edit')}</option></select>
								<button class="min-h-11 rounded border px-3 text-exp" aria-label={t('sharing.remove_named', { email: share.email })} onclick={() => removeShare(share)}>{t('sharing.remove')}</button>
							</li>
						{/each}
					</ul>
				{:else}<p>{t('sharing.empty')}</p>{/if}
			</section>

			<section aria-labelledby="purge-zone" class="rounded-xl border border-exp/60 bg-surface p-4 lg:p-6">
				<div class="flex items-start gap-3">
					<span class="grid size-10 shrink-0 place-items-center rounded-lg bg-exp/10 text-exp"><TriangleAlert class="size-5" /></span>
					<div class="min-w-0">
						<h2 id="purge-zone" class="text-xl font-semibold text-exp">{t('purge.zone.title')}</h2>
						<p class="mt-1 text-sm text-muted">{t('purge.acct.zone.sub')}</p>
					</div>
				</div>
				<div class="mt-4 flex flex-col justify-between gap-3 sm:flex-row sm:items-center">
					<div class="min-w-0">
						<p class="text-[15px] font-semibold">{t('purge.acct.title')}</p>
						<p class="mt-0.5 text-sm text-muted">{#each t('purge.acct.desc', { movements: purge?.account.movements.toLocaleString(i18n.lang) ?? '…' }).split('**') as part, i (i)}{#if i % 2}<span class="num">{part}</span>{:else}{part}{/if}{/each}</p>
					</div>
					<button type="button" class="inline-flex min-h-11 w-full shrink-0 items-center justify-center gap-2 rounded-lg border border-exp px-4 text-sm font-semibold text-exp sm:w-auto" disabled={!purge} onclick={() => (purging = true)}><Trash2 class="size-4" />{t('purge.acct.btn')}</button>
				</div>
			</section>
		{:else}
			<div class="rounded-xl border border-line/60 bg-surface p-4">
				<p>{t('accounts.read_only')}</p>
				<dl class="mt-3 grid grid-cols-[auto_1fr] gap-x-4 gap-y-2"><dt>{t('accounts.type')}</dt><dd>{accountType(account.type)}</dd><dt>{t('accounts.currency')}</dt><dd>{account.currency}</dd><dt>{t('accounts.initial_balance')}</dt><dd>{formatMoney(account.initial_balance, account.currency, i18n.lang)}</dd></dl>
			</div>
		{/if}
	{:else if error}<p role="alert" class="text-exp">{error}</p>{/if}
</div>

{#if purging && purge}
	<PurgeDialog mode="account" counts={purge.counts} account={purge.account} totp={purge.totp} hasPassword={purge.hasPassword} onclose={() => (purging = false)} ondone={purgedDone} />
{/if}

{#if purged}
	<div role="status" class="fixed inset-x-4 bottom-4 z-50 flex items-start gap-3 rounded-xl border border-inc/50 bg-surface p-3 shadow-2xl sm:inset-x-auto sm:bottom-6 sm:right-6 sm:max-w-sm">
		<CircleCheck class="mt-0.5 size-5 shrink-0 text-inc" />
		<p class="min-w-0 flex-1 text-sm"><span class="block font-semibold">{t('purge.done.title')}</span>{t('purge.acct.done', { movements: purged.movements.toLocaleString(i18n.lang) })}</p>
		<button type="button" class="-m-2 grid size-11 place-items-center text-muted" aria-label={t('profile.close')} onclick={() => (purged = null)}><X class="size-4" /></button>
	</div>
{/if}
</Shell>
