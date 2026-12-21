<script lang="ts">
	import Busy from '#lib/ui/Busy.svelte';
	import { tick, untrack } from 'svelte';
	import { ArrowLeftRight, BellRing, CalendarClock, Check, ChevronDown, ChevronRight, CircleAlert, Info, LocateFixed, Lock, Pencil, Plus, RefreshCw, Split, X } from '@lucide/svelte';
	import Attachments from '#lib/Attachments.svelte';
	import { ApiError, client, codeOf, ok, type Schemas } from '#lib/api.ts';
	import { localInputNow } from '#lib/date.ts';
	import { errorText, i18n, t } from '#lib/i18n.svelte.ts';
	import { currencySymbol, difference, formatMoney, groupAmount, parseGrouped, parseKeypad, rate as ratio } from '#lib/money.ts';
	import { installmentPreview } from '#lib/installments.ts';
	import { connectivity } from '#lib/connectivity.svelte.ts';
	import { me } from '#lib/me.svelte.ts';
	import { rangeQuery } from '#lib/period.svelte.ts';
	import { cachedSnapshot } from '#lib/offline/repository.ts';
	import { offlineState } from '#lib/offline/state.svelte.ts';
	import AccountSelect from '#lib/ui/AccountSelect.svelte';
	import AmountField from '#lib/ui/AmountField.svelte';
	import CurrencyPicker from '#lib/ui/CurrencyPicker.svelte';
	import DateTimeFields from '#lib/ui/DateTimeFields.svelte';
	import { deleteButton, label, row, sheet } from '#lib/ui/formStyles.ts';
	import CategoryGrid from '#lib/ui/CategoryGrid.svelte';
	import ConvertDialog from '#lib/ui/ConvertDialog.svelte';
	import ConvertToTransferDialog from '#lib/ui/ConvertToTransferDialog.svelte';
	import { showToast } from '#lib/toast.svelte.ts';
	import DeletePlanDialog from '#lib/ui/DeletePlanDialog.svelte';
	import EditPlanDialog from '#lib/ui/EditPlanDialog.svelte';
	import InstallmentPicker from '#lib/ui/InstallmentPicker.svelte';
	import PayoffDialog from '#lib/ui/PayoffDialog.svelte';
	import PlanCard from '#lib/ui/PlanCard.svelte';
	import Keypad from '#lib/ui/Keypad.svelte';
	import ReminderSheet from '#lib/ui/ReminderSheet.svelte';
	import TagChips from '#lib/ui/TagChips.svelte';

	type Entry = Schemas['EntryOut'];
	const CURRENCIES = ['CRC', 'USD', 'EUR'];
	let {
		kind: startKind,
		entry,
		onsaved,
		onclose,
		onattachments
	}: { kind: 'expense' | 'income'; entry?: Entry; onsaved: (e: Entry) => void | Promise<void>; onclose: () => void; onattachments?: (id: string, has: boolean) => void } = $props();

	let dialog: HTMLDialogElement;
	let reminderTrigger = $state<HTMLButtonElement>();
	// Props only seed the form; they are read once.
	// A new entry's date and time wait for the profile's timezone (below): no guess in the meantime, Save stays off.
	const seed = untrack(() => {
		const [date = '', time = ''] = (entry?.occurred_local ?? '').split('T');
		return { date, time, entry, kind: entry?.kind === 'income' ? ('income' as const) : startKind };
	});
	// Entry amounts carry 4 decimals; the keypad has 2. Only a changed amount is sent back, so nothing is rounded silently.
	const keypad = (amount: string) => amount.replace(/^-/, '').replace(/(\.\d\d)\d*$/, '$1');
	const startAcct = seed.entry ? keypad(seed.entry.amount) : '';
	// A charge in a currency the app cannot convert (a bank mail's GBP) stays the read-only "Original" row.
	const legacyOriginal = !!seed.entry?.original_currency && !CURRENCIES.includes(seed.entry.original_currency);
	const seedOriginal = seed.entry?.original_amount && seed.entry.original_currency && !legacyOriginal ? seed.entry : null;
	// An entry opens showing its account amount; its original comes back when the same currency is chosen again.
	const origTyped = seedOriginal ? keypad(seedOriginal.original_amount!) : '';
	const key = crypto.randomUUID(); // one per opening: a retry after a lost response must not create a second entry
	let accounts = $state<Schemas['AccountOut'][]>([]),
		categories = $state<Schemas['CategoryOut'][]>([]),
		tags = $state<Schemas['TagOut'][]>([]),
		timezone = $state(''),
		loaded = $state(false),
		kind = $state(seed.kind),
		amountText = $state(startAcct),
		origCurrency = $state(''),
		acctText = $state(''),
		originalCleared = $state(false),
		recalcTried = $state(false),
		doneKey = $state(''),
		acctTouched = $state(false),
		quote = $state<Schemas['SuggestOut'] | null>(null),
		quoteFailed = $state(false),
		quoteBusy = $state(false),
		recalcNote = $state(''),
		picker = $state(false),
		accountId = $state(seed.entry?.account_id ?? ''),
		categoryId = $state(seed.entry?.category?.id ?? ''),
		tagIds = $state(seed.entry?.tags.map((tag) => tag.id) ?? []),
		date = $state(seed.date),
		time = $state(seed.time),
		description = $state(seed.entry?.description ?? ''),
		location = $state<{ lat: number; lon: number; acc?: number } | null>(seed.entry?.location ? { lat: seed.entry.location.latitude, lon: seed.entry.location.longitude, acc: seed.entry.location.accuracy_m ?? undefined } : null),
		locationChanged = false,
		locationDenied = $state(false),
		more = $state(false),
		reminderOpen = $state(false),
		reminderLocal = $state(seed.entry?.remind_local ?? ''),
		reminderChanged = $state(false),
		repeat = $state(false),
		repeatFreq = $state<'monthly' | 'weekly' | 'yearly'>('monthly'),
		repeatInterval = $state(1),
		repeatEnd = $state(''),
		repeatVariable = $state(false),
		plazos = $state(false),
		instN = $state(12),
		commission = $state<Schemas['Commission']>(),
		plan = $state<Schemas['PlanOut'] | null>(null),
		planDialog = $state<'convert' | 'payoff' | 'edit' | 'delete' | 'transfer' | null>(null),
		splitting = $state(false),
		parts = $state([
			{ amount: '', category_id: '', description: '' },
			{ amount: '', category_id: '', description: '' }
		]),
		error = $state(''),
		saving = $state(false),
		deleting = $state(false);

	// Transfer legs and split entries have their own endpoints; the plain PATCH refuses them.
	const plain = $derived(!entry || ((entry.kind === 'expense' || entry.kind === 'income') && !entry.is_split_parent && !entry.split_parent_id));
	const offlineMode = $derived(typeof navigator !== 'undefined' && (!navigator.onLine || connectivity.status === 'offline' || connectivity.status === 'serverUnavailable'));
	const writable = $derived(loaded && plain && !offlineMode && (!entry || accounts.some((a) => a.id === entry.account_id && a.access !== 'view')));
	// An existing entry moves only between same-currency accounts of its owner (not archived, not view-only); installment entries stay put.
	// Only the owner can tell which accounts share an owner, so someone else's shared account offers no move.
	// A planned occurrence of a recurring rule is still owed by the rule: its account is changed on the recurrence.
	const ruleOwed = $derived(!!entry?.rule_id && entry.planned);
	const movable = $derived(writable && !!entry && !entry.installment && !ruleOwed && accounts.find((a) => a.id === entry.account_id)?.access === 'owner');
	const choices = $derived(entry ? (movable ? accounts.filter((a) => a.id === entry.account_id || (a.currency === entry.currency && !a.archived && a.access === 'owner')) : accounts) : accounts.filter((a) => !a.archived && a.access !== 'view'));
	const currency = $derived(accounts.find((a) => a.id === accountId)?.currency ?? entry?.currency ?? '');
	const shown = $derived(categories.filter((c) => c.kind === kind && !c.archived && !c.system));
	const amount = $derived(parseKeypad(amountText));
	const validTyped = $derived(amount !== null && amount !== '0.00');
	// Another currency than the account's: the keypad holds what was charged, the card holds the account amount (the one stored).
	const foreign = $derived(!!origCurrency && origCurrency !== currency);
	const typedCurrency = $derived(foreign ? origCurrency : currency);
	const acctValue = $derived(foreign ? parseGrouped(acctText, i18n.lang) : null);
	const acctOk = $derived(!foreign || (acctValue !== null && acctValue !== '0.00'));
	const validAmount = $derived(validTyped && acctOk);
	const pairOk = $derived(origCurrency === 'CRC' || currency === 'CRC');
	const foreignUnit = $derived(origCurrency === 'CRC' ? currency : origCurrency);
	const quoteKey = $derived(foreign && pairOk && validTyped && date ? `${origCurrency}|${currency}|${amount}|${date}` : '');
	// What was saved: opening an entry never recalculates, only a change of currency, account, date or typed amount does.
	// The saved amount stays through a change of date or account; only the typed amount or the Recalculate button changes it.
	const fromSaved = $derived(!!seedOriginal && foreign && origCurrency === seedOriginal.original_currency && amount === origTyped && !recalcTried);
	const saved = $derived(fromSaved && !quote);
	const savedEdited = $derived(saved && acctTouched && acctValue !== startAcct);
	const corrected = $derived(acctTouched && !!quote?.amount && acctValue !== quote.amount);
	const noRate = $derived(foreign && !!date && validTyped && !quote && !saved && (!pairOk || (doneKey === quoteKey && !quoteBusy)));
	const effective = $derived.by(() => {
		if (!foreign || !pairOk || !amount || !acctValue) return null;
		const [crc, other] = origCurrency === 'CRC' ? [amount, acctValue] : [acctValue, amount];
		return ratio(crc, other, 2);
	});
	const money = (value: string, cur: string) => formatMoney(value, cur, i18n.lang);
	const rateText = (value: string) => t('cur.per', { rate: money(value, 'CRC'), unit: `${currencySymbol(foreignUnit)}1` });
	const sourceName = (code: string) => t(`cur.source_${code}` as 'cur.source_bccr');
	const dmy = (iso: string) => `${iso.slice(8, 10)}/${iso.slice(5, 7)}/${iso.slice(2, 4)}`;
	// The reason the currency stays the account's, if any.
	const curBlock = $derived(entry ? (entry.installment ? 'installment' : entry.is_split_parent || entry.split_parent_id ? 'split' : entry.rule_id ? 'rule' : '') : plazos || repeat ? 'new' : '');
	let seq = 0;
	// The day's rate for the typed amount. `force` is the Recalculate button: it also takes over a corrected or saved amount.
	async function refresh(force = false) {
		const key = quoteKey, mine = ++seq;
		quoteFailed = false;
		if (!key) {
			quote = null;
			recalcNote = '';
			// No rate pair now (the account moved to another currency): the old amount no longer applies unless typed for this pair.
			if (foreign && !acctTouched) acctText = '';
			return;
		}
		if (fromSaved && !force) {
			quote = null;
			recalcNote = '';
			// Back to the saved typed amount: the saved account amount comes back unless it was edited by hand.
			if (!acctTouched) acctText = groupAmount(startAcct, i18n.lang);
			return;
		}
		quoteBusy = true;
		let out: Schemas['SuggestOut'] | null = null;
		try {
			out = await ok(client.GET('/transfers/suggest', { params: { query: { from: origCurrency, to: currency, amount: amount!, date } } }));
		} catch {
			quoteFailed = true;
		}
		if (mine !== seq) return;
		quoteBusy = false;
		doneKey = key;
		quote = out?.amount ? out : null;
		if (force) {
			acctTouched = false;
			recalcTried = true;
		}
		if (acctTouched && !force) return;
		if (quote?.amount) {
			const before = acctValue;
			acctText = groupAmount(quote.amount, i18n.lang);
			recalcNote = before && before !== quote.amount ? t('cur.recalc_status', { from: money(before, currency), to: money(quote.amount, currency) }) : '';
		} else {
			recalcNote = '';
			if (!force) acctText = '';
		}
	}
	// A typed account amount belongs to the pair of currencies it was typed for.
	$effect(() => {
		void `${origCurrency}|${currency}`;
		untrack(() => (acctTouched = false));
	});
	$effect(() => {
		void quoteKey;
		untrack(() => void refresh());
	});
	// An account in the typed currency makes it the account's own.
	$effect(() => {
		if (origCurrency && origCurrency === currency) origCurrency = '';
	});
	const repeatOk = $derived(!repeat || Number.isInteger(repeatInterval) && repeatInterval >= 1 && repeatInterval <= 120);
	// Split parts are checked against the exact stored amount (4 dp), not the 2 dp the keypad shows.
	const partAmounts = $derived(parts.map((p) => parseKeypad(p.amount, 4)));
	const storedAmount = $derived(entry ? entry.amount.replace(/^-/, '') : '0');
	// Parts are checked in exact units (money.ts); a blank or invalid part counts as 0 and keeps Save off.
	const missing = $derived(difference(storedAmount, partAmounts.map((a) => a ?? '0.0000')));
	const splitOk = $derived(missing === '0.0000' && partAmounts.every((a) => a !== null && a !== '0.0000'));
	// The Pago section is for new expenses; an existing one can become a plan; an installment entry shows its plan.
	const showPago = $derived(!entry && kind === 'expense');
	const canConvert = $derived(!!entry && writable && entry.kind === 'expense' && !entry.installment && !entry.is_split_parent && !entry.split_parent_id);
	// "Pago entre tus cuentas": offered on every expense the user can write, with the reason when it cannot be converted (never hidden).
	const transferTargets = $derived(entry ? accounts.filter((a) => a.id !== entry.account_id && !a.archived && a.access !== 'view') : []);
	const showTransfer = $derived(loaded && !!entry && entry.kind === 'expense' && accounts.some((a) => a.id === entry.account_id && a.access !== 'view'));
	const transferBlock = $derived(!entry ? '' : offlineMode ? 'offline' : entry.installment ? 'installment' : entry.is_split_parent || entry.split_parent_id ? 'split' : entry.rule_id ? 'rule' : !transferTargets.length ? 'noaccount' : '');
	// The keypad gives way to the Save button whenever the form has more to scroll through.
	const compact = $derived(more || (showPago && plazos) || !!entry?.installment || foreign);
	// A split part carries no plan: only its parent tells that it is a cuota, whose deletion the server always refuses.
	let parentFree = $state(false);
	// Wider than `writable`: adjustments and split parts are read-only here but can be deleted. Installments go from their plan.
	const deletable = $derived(loaded && !offlineMode && !!entry && entry.kind !== 'transfer' && !entry.installment && (!entry.split_parent_id || parentFree) && accounts.some((a) => a.id === entry.account_id && a.access !== 'view'));
	const canSave = $derived(writable && !saving && !deleting && !!accountId && !!date && !!time && validAmount && repeatOk && (!splitting || splitOk) && (!(showPago && plazos) || !!installmentPreview(amount, instN, commission)));
	const acctFinal = $derived(foreign ? acctValue : amount);
	const originalPatch = $derived(foreign ? (origCurrency !== seedOriginal?.original_currency || amount !== origTyped ? { original_amount: amount!, original_currency: origCurrency } : {}) : originalCleared ? { original_amount: null, original_currency: null } : {});
	const occurredLocal = $derived(`${date}T${time}`);
	const reminderCategory = $derived(categories.find((category) => category.id === categoryId)?.name ?? entry?.category?.name ?? t('entries.no_category'));
	const reminderLabel = $derived(reminderChanged ? reminderLocal.slice(8, 10) + '/' + reminderLocal.slice(5, 7) + '/' + reminderLocal.slice(2, 4) + ' ' + reminderLocal.slice(11, 16) : entry?.remind_at ?? '');
	const canEditReminder = $derived(!entry || entry.created_by_me);
	const title = $derived(entry ? t('entries.edit') : kind === 'expense' ? t('entries.new_expense') : t('entries.new_income'));
	const tone = $derived(kind === 'income' ? { bg: 'bg-incf', border: 'border-incf' } : { bg: 'bg-expf', border: 'border-expf' });

	$effect(() => {
		dialog.showModal();
		const load = async () => {
			try {
				const [a, c, g, profile] = await Promise.all([ok(client.GET('/accounts')), ok(client.GET('/categories')), ok(client.GET('/tags')), ok(client.GET('/me'))]);
				if (!entry) [date, time] = localInputNow(profile.timezone).split('T');
				timezone = profile.timezone;
				accounts = a;
				categories = c;
				tags = g.filter((tag) => !tag.archived);
				accountId ||= choices[0]?.id ?? '';
				loaded = true;
			} catch (err) {
				if (!(err instanceof ApiError && err.status < 500) && me.id) {
					try {
						const snapshot = await cachedSnapshot(me.id, rangeQuery());
						if (snapshot) {
							if (!entry) [date, time] = localInputNow(offlineState.cachedProfile?.timezone ?? me.timezone).split('T');
							timezone = offlineState.cachedProfile?.timezone ?? me.timezone;
							accounts = snapshot.accounts;
							categories = snapshot.categories;
							tags = snapshot.tags.filter((tag) => !tag.archived);
							accountId ||= choices[0]?.id ?? '';
							loaded = true;
							return;
						}
					} catch (storageError) {
						offlineState.error = 'storage';
						console.error('Offline entry references could not be read', storageError);
					}
				}
				error = typeof navigator !== 'undefined' && !navigator.onLine ? t('offline.not_downloaded') : errorText(codeOf(err));
			}
		};
		void load();
	});

	$effect(() => {
		const id = entry?.installment?.plan_id;
		if (id) ok(client.GET('/installment-plans/{id}', { params: { path: { id } } })).then((p) => (plan = p)).catch((err) => (error = errorText(codeOf(err))));
	});
	$effect(() => {
		const parent = entry?.split_parent_id;
		if (!parent) return;
		// There is no single-entry endpoint: parts share their parent's account and day.
		const from = entry.occurred_local.slice(0, 10);
		const to = new Date(Date.parse(`${from}T00:00:00Z`) + 864e5).toISOString().slice(0, 10);
		// On failure Delete just stays hidden.
		ok(client.GET('/entries', { params: { query: { from, to, account: entry.account_id } } })).then((day) => (parentFree = day.some((e) => e.id === parent && !e.installment))).catch(() => {});
	});
	const press = (k: string) => (amountText += k);
	const createTag = async (name: string) => {
		if (offlineMode) throw new Error(t('offline.save_disabled'));
		const tag = await ok(client.POST('/tags', { body: { name } }));
		tags = [...tags, tag];
		return tag;
	};

	function locate() {
		locationDenied = false;
		if (!navigator.geolocation) return (locationDenied = true);
		navigator.geolocation.getCurrentPosition(
			(p) => {
				location = { lat: p.coords.latitude, lon: p.coords.longitude, acc: p.coords.accuracy > 0 ? Math.round(p.coords.accuracy) : undefined };
				locationChanged = true;
			},
			() => (locationDenied = true),
			{ timeout: 10_000 }
		);
	}
	const locationBody = () => (location ? { latitude: location.lat.toFixed(6), longitude: location.lon.toFixed(6), accuracy_m: location.acc } : null);

	async function save(event?: SubmitEvent) {
		event?.preventDefault();
		if (!canSave || offlineMode) return;
		error = '';
		saving = true;
		try {
			const occurred_at = `${date}T${time}`;
			let result: Entry;
			if (entry && splitting) {
				result = await ok(client.PUT('/entries/{id}/split', { params: { path: { id: entry.id } }, body: { parts: parts.map((p, i) => ({ amount: partAmounts[i]!, category_id: p.category_id || null, description: p.description })) } }));
			} else if (entry) {
				result = await ok(client.PATCH('/entries/{id}', { params: { path: { id: entry.id } }, body: { amount: acctFinal === startAcct ? undefined : acctFinal, ...(originalPatch), ...(accountId === entry.account_id ? {} : { account_id: accountId }), category_id: categoryId || null, tag_ids: tagIds, ...(date === seed.date && time === seed.time ? {} : { occurred_at }), ...(reminderChanged ? { remind_at: reminderLocal || null } : {}), description, location: locationChanged ? locationBody() : undefined } }));
			} else {
				result = await ok(client.POST('/entries', { body: { kind, amount: acctFinal!, ...(foreign ? { original_amount: amount!, original_currency: origCurrency } : {}), account_id: accountId, category_id: categoryId || undefined, tag_ids: tagIds, occurred_at, ...(reminderLocal ? { remind_at: reminderLocal } : {}), ...(repeat ? { repeat: { freq: repeatFreq, interval: repeatInterval, end_date: repeatEnd || null, variable: repeatVariable } } : {}), description, location: locationBody(), idempotency_key: key, ...(showPago && plazos ? { installments: instN, commission } : {}) } }));
			}
			await onsaved(result);
			dialog.close();
		} catch (err) {
			error = errorText(codeOf(err));
		} finally {
			saving = false;
		}
	}

	async function remove() {
		if (!deletable || !entry || saving || deleting) return;
		// A part cannot go alone: deleting its parent takes every part.
		const split = !!entry.split_parent_id || entry.is_split_parent;
		if (!confirm(t(split ? 'entries.delete_split_confirm' : 'entries.delete_confirm'))) return;
		error = '';
		deleting = true;
		try {
			await ok(client.DELETE('/entries/{id}', { params: { path: { id: entry.split_parent_id ?? entry.id } } }));
			await onsaved(entry);
			dialog.close();
		} catch (err) {
			error = errorText(codeOf(err));
		} finally {
			deleting = false;
		}
	}

	// Plan actions end the same way: the list reloads and the sheet closes.
	async function planDone() {
		planDialog = null;
		if (entry) await onsaved(entry);
		dialog.close();
	}
	async function transferDone() {
		if (entry) showToast(t('conv.done', { amount: formatMoney(entry.amount.replace(/^-/, ''), entry.currency, i18n.lang) }));
		await planDone();
	}
	async function undoPayoff() {
		if (offlineMode || !plan) return;
		error = '';
		try {
			await ok(client.DELETE('/installment-plans/{id}/payoff', { params: { path: { id: plan.id } } }));
			await planDone();
		} catch (err) {
			error = errorText(codeOf(err));
		}
	}

	async function clearReminder() {
		if (offlineMode || !entry) return;
		error = '';
		try {
			const result = await ok(client.PATCH('/entries/{id}', { params: { path: { id: entry.id } }, body: { remind_at: null } }));
			reminderLocal = '';
			reminderChanged = false;
			await onsaved(result);
		} catch (err) {
			error = errorText(codeOf(err));
		}
	}
	function closeReminder() {
		reminderOpen = false;
		void tick().then(() => reminderTrigger?.focus());
	}
</script>

{#snippet lockedRow(icon: typeof CalendarClock, name: string, id: string)}
	{@const Icon = icon}
	<button type="button" aria-disabled="true" aria-describedby={id} class="{row} text-muted"><Icon class="size-5" aria-hidden="true" /><span class="flex-1">{name}</span><Lock class="size-4" aria-hidden="true" /></button>
	<p {id} class="text-xs text-muted"><span class="font-semibold text-ink">{t('cur.not_available')}</span> {t('cur.choose_account', { account: currency })}</p>
{/snippet}

<dialog bind:this={dialog} aria-label={title} {onclose} oncancel={(event) => { if (reminderOpen) { event.preventDefault(); closeReminder(); } }} class={sheet}>
	<form onsubmit={save} class="flex min-h-0 flex-1 flex-col">
		<header class="flex min-h-14 shrink-0 items-center gap-1 border-b border-line px-2">
			<button type="button" class="grid size-11 place-items-center rounded-lg" aria-label={t('entry.close')} onclick={() => dialog.close()}><X class="size-5" aria-hidden="true" /></button>
			{#if entry}
				<h2 class="mx-auto font-semibold">{title}</h2>
			{:else}
				<label class="relative mx-auto flex min-h-11 items-center gap-1.5 rounded-lg pl-3 font-semibold focus-within:outline focus-within:outline-2 focus-within:outline-acct">
					<span class="size-2.5 rounded-full {tone.bg}"></span>
					<select aria-label={t('entries.kind')} class="appearance-none bg-transparent pr-9 font-semibold !outline-none" bind:value={kind} onchange={() => (categoryId = '')}>
						<option value="expense">{t('entries.new_expense')}</option><option value="income">{t('entries.new_income')}</option>
					</select>
					<ChevronDown class="pointer-events-none absolute right-3 size-4 text-muted" aria-hidden="true" />
				</label>
			{/if}
			<span class="size-11"></span>
		</header>
		{#if offlineMode}<p role="status" class="border-b border-line bg-surface2 px-4 py-2 text-sm text-muted">{t(entry ? 'offline.read_only' : 'offline.save_disabled')}</p>{/if}

		<div class="flex min-h-0 flex-1 flex-col lg:grid lg:grid-cols-[330px_1fr] lg:grid-rows-[auto_1fr]">
			<div class="lg:border-r lg:border-line lg:bg-surface">
				<div class="px-4 pb-2 pt-3 lg:px-5 lg:pt-6">
					<AmountField label={t('entries.amount')} bind:value={amountText} currency={typedCurrency} line="border-b-2 pb-2 {tone.border}" tone={kind === 'income' ? 'text-inc' : 'text-exp'} invalid={!!amountText && !amount} readonly={!writable || splitting} inputmode={compact ? 'decimal' : 'none'} maxlength={15} pill={writable && !legacyOriginal ? { label: t('cur.pill', { currency: typedCurrency }), onclick: () => (picker = true), locked: !!curBlock, why: curBlock ? 'cur-why' : undefined } : undefined} />
					<p class="mt-1.5 h-4 text-xs text-muted">{amountText && !amount ? errorText('invalid_amount') : foreign ? t('cur.sub', { kind: t(kind === 'income' ? 'cur.kind_income' : 'cur.kind_expense'), currency: origCurrency, account: currency }) : entry?.installment && entry.installment.no > 0 ? t('inst.sub', { currency, no: String(entry.installment.no), n: String(entry.installment.n) }) : showPago && plazos ? t('inst.total_in', { currency }) : t(kind === 'income' ? 'entry.income_in' : 'entry.expense_in', { currency })}</p>
					{#if curBlock}<p id="cur-why" class="mt-2 text-xs text-muted"><span class="font-semibold text-ink">{t('cur.blocked')}</span> {t(curBlock === 'new' ? 'cur.why_new' : (`cur.why_${curBlock}` as 'cur.why_rule'), { account: currency })}</p>{/if}
					{#if foreign}
						<div class="mt-4 space-y-2 rounded-xl border border-line bg-surface p-3">
							<div class="flex items-center justify-between gap-2">
								<h3 class="text-xs font-semibold uppercase tracking-wide text-muted">{t('cur.card', { currency })}</h3>
								{#if corrected || savedEdited}<span class="inline-flex items-center gap-1 rounded-full border border-warn px-3 text-xs font-semibold"><Pencil class="size-3.5" aria-hidden="true" />{t('cur.badge_corrected')}</span>
								{:else if saved && acctValue === startAcct}<span class="inline-flex items-center gap-1 rounded-full bg-surface2 px-3 text-xs font-semibold"><Check class="size-3.5" aria-hidden="true" />{t('cur.badge_saved')}</span>
								{:else if !acctValue || acctValue === '0.00'}<span class="inline-flex items-center gap-1 rounded-full border border-warn px-3 text-xs font-semibold"><CircleAlert class="size-3.5" aria-hidden="true" />{t('cur.badge_missing')}</span>{/if}
							</div>
							<label class="flex min-h-11 items-center gap-2 rounded-lg bg-surface2 px-3 focus-within:outline focus-within:outline-2 focus-within:outline-acct {corrected || noRate ? 'border-2 border-warn' : ''}">
								<span class="num font-semibold" aria-hidden="true">{currencySymbol(currency)}</span>
								<input aria-label={t('cur.account_amount', { currency })} inputmode="decimal" autocomplete="off" maxlength="15" placeholder={groupAmount('0.00', i18n.lang)} class="num min-w-0 flex-1 bg-transparent font-semibold !outline-none" bind:value={acctText} oninput={() => { acctTouched = true; recalcNote = ''; }} />
								<Pencil class="size-4 text-muted" aria-hidden="true" />
							</label>
							{#if noRate || quoteFailed}
								<p class="flex gap-2 text-xs text-muted"><Info class="mt-0.5 size-4 shrink-0" aria-hidden="true" /><span>{quoteFailed ? t('cur.rate_failed') : pairOk ? t('cur.no_rate_line', { date: dmy(date) }) : t('cur.no_pair_line', { from: origCurrency, to: currency })}</span></p>
								<div role="alert" class="rounded-lg border border-warn p-3 text-sm"><b>{pairOk ? t('cur.no_rate_title', { from: origCurrency, to: currency }) : t('cur.no_pair_title', { from: origCurrency, to: currency })}</b> {pairOk ? t('cur.no_rate_body', { to: currency }) : t('cur.no_pair_body', { to: currency })}</div>
							{:else if quote?.rate && quote.rate_date && quote.source}
								<p class="flex gap-2 text-xs text-muted"><Info class="mt-0.5 size-4 shrink-0" aria-hidden="true" />
									<span data-testid="entry-rate">{#if corrected && effective}{t('cur.effective')} <b class="text-ink">{rateText(effective)}</b> {t('cur.effective_calc', { from: money(amount!, origCurrency).replace(/^\D+/, ''), to: money(acctValue!, currency).replace(/^\D+/, '') })} {t('cur.day_rate', { rate: money(quote.rate, 'CRC') })}{:else}{t('cur.rate')} <b class="text-ink">{rateText(quote.rate)}</b> {quote.rate_date === date ? t('cur.rate_of', { date: dmy(quote.rate_date), source: sourceName(quote.source) }) : t('cur.rate_earlier', { date: dmy(quote.rate_date), source: sourceName(quote.source), entry: dmy(date) })} {t('cur.rate_changes')}{/if}</span></p>
							{:else if saved && effective}
								<p class="flex gap-2 text-xs text-muted"><Info class="mt-0.5 size-4 shrink-0" aria-hidden="true" /><span data-testid="entry-rate">{t('cur.effective_saved')} <b class="text-ink">{rateText(effective)}</b> {t('cur.effective_calc', { from: money(amount!, origCurrency).replace(/^\D+/, ''), to: money(acctValue!, currency).replace(/^\D+/, '') })} {t('cur.saved_note', { date: dmy(date) })}</span></p>
							{/if}
							{#if recalcNote}<p role="status" class="text-xs text-muted">{recalcNote}</p>{/if}
							{#if savedEdited}<p role="status" class="flex gap-2 rounded-lg border border-warn p-3 text-sm"><Pencil class="mt-0.5 size-4 shrink-0" aria-hidden="true" /><span><b>{t('cur.corrected_title')}</b> {t('cur.corrected_body', { original: money(amount!, origCurrency) })}</span></p>{/if}
							{#if corrected && quote?.amount}
								<div role="status" class="flex gap-2 rounded-lg border border-warn p-3 text-sm"><Pencil class="mt-0.5 size-4 shrink-0" aria-hidden="true" />
									<div class="space-y-2"><p><b>{t('cur.corrected_title')}</b> {t('cur.corrected_body', { original: money(amount!, origCurrency) })}</p>
										<button type="button" class="inline-flex min-h-11 items-center gap-2 rounded-lg border border-line bg-surface px-3 font-semibold" onclick={() => { acctText = groupAmount(quote!.amount!, i18n.lang); acctTouched = false; }}><RefreshCw class="size-4" aria-hidden="true" />{t('cur.recalc', { amount: money(quote.amount, currency) })}</button></div></div>
							{:else if saved}
								<button type="button" class="inline-flex min-h-11 items-center gap-2 rounded-lg border border-line bg-surface px-3 text-sm font-semibold" onclick={() => refresh(true)}><RefreshCw class="size-4" aria-hidden="true" />{t('cur.recalc_saved', { date: dmy(date) })}</button>
							{/if}
						</div>
					{/if}
					<input aria-label={t('entries.description')} placeholder={t('entries.description')} maxlength="500" readonly={!writable} class="mt-5 min-h-11 w-full rounded-lg bg-surface2 px-3 text-sm" bind:value={description} />
					{#if description.length >= 450}<p class="num mt-1 text-right text-xs text-muted">{description.length}/500</p>{/if}
				</div>
			</div>

			<div class="min-h-0 flex-1 overflow-y-auto lg:col-start-2 lg:row-span-2 lg:row-start-1">
				<div class="min-w-0 space-y-4 px-4 py-3 lg:px-6 lg:py-5">
					<fieldset disabled={!writable} class="min-w-0 space-y-4">
					{#if loaded && !plain}<p>{t('entries.read_only')}</p>{:else if loaded && entry && !writable}<p>{t('entries.view_only')}</p>{/if}
					{#if loaded && !entry && !choices.length}<p role="alert" class="text-exp">{t('entry.no_account')}</p>{/if}
					{#if entry?.installment}<div><p class={label}>{t('inst.plan_section')}</p><PlanCard {entry} {plan} {writable} onpayoff={() => (planDialog = 'payoff')} onedit={() => (planDialog = 'edit')} ondelete={() => (planDialog = 'delete')} onundo={undoPayoff} /></div>{/if}
					<div><p class={label}>{t('entries.category')}</p>{#if loaded && entry?.category && !writable}<p>{entry.category.original && entry.category.owner ? `${entry.category.original} · ${entry.category.owner}` : entry.category.name}</p>{:else}<CategoryGrid categories={shown} bind:value={categoryId} />{/if}{#if entry?.installment && entry.installment.no > 0 && categoryId !== (entry.category?.id ?? '')}<p class="mt-2 text-xs text-muted">{t('inst.cat_future')}</p>{/if}</div>
					<div><p class={label}>{t('entries.tags')}</p><TagChips {tags} bind:selected={tagIds} oncreate={createTag} /></div>
					<div class="space-y-2">
						<p class={label}>{t('entry.account_date')}</p>
						{#if entry?.original_amount && entry.original_currency && !foreign && !originalCleared}<p class={row}><span class="flex-1 text-muted">{t('entry.original')}</span><span class="num" data-testid="entry-original">{formatMoney(entry.original_amount, entry.original_currency, i18n.lang)}</span></p>{/if}
						<AccountSelect label={t('entries.account')} bind:value={accountId} accounts={choices} disabled={(!!entry && !movable) || !writable} />
						{#if ruleOwed}<p class="text-xs text-muted">{t('entry.account_on_rule')}</p>{/if}
						<DateTimeFields bind:date bind:time />
					</div>

					{#if showPago}
						<div class="space-y-2">
							<p class={label}>{t('inst.section')}</p>
							{#if foreign}{@render lockedRow(CalendarClock, t('inst.toggle'), 'cur-why-inst')}{:else}<div class="space-y-3">
								<button type="button" role="switch" aria-checked={plazos} aria-label={t('inst.toggle')} class="{row} focus-visible:ring-2 focus-visible:ring-acc" onclick={() => (plazos = !plazos)}>
									<CalendarClock class="size-5 text-acct" aria-hidden="true" /><span class="flex-1 font-semibold">{t('inst.toggle')} <span class="font-normal text-muted">· {t('inst.rate0')}</span></span>
									<span class="relative h-6 w-11 shrink-0 rounded-full {plazos ? 'bg-incf' : 'border border-line bg-surface'}" aria-hidden="true"><span class="absolute top-0.5 size-5 rounded-full bg-white shadow {plazos ? 'right-0.5' : 'left-0.5'}"></span></span>
								</button>
								{#if plazos}<InstallmentPicker bind:commission bind:n={instN} total={amount} {currency} first={date} range="range_new" />{/if}
							</div>{/if}
						</div>
					{:else if canConvert && foreign}
							<div class="space-y-2"><p class={label}>{t('inst.convert_section')}</p>{@render lockedRow(CalendarClock, t('inst.convert_row'), 'cur-why-conv')}</div>
						{:else if canConvert}
						<div class="space-y-2"><p class={label}>{t('inst.convert_section')}</p><button type="button" aria-haspopup="dialog" class={row} onclick={() => (planDialog = 'convert')}><CalendarClock class="size-5 text-muted" aria-hidden="true" /><span class="flex-1">{t('inst.convert_row')}</span><ChevronRight class="size-4 text-muted" aria-hidden="true" /></button></div>
					{/if}

					</fieldset>

					{#if showTransfer}
						<div class="space-y-2">
							<p class={label}>{t('conv.section')}</p>
							{#if transferBlock}
								<button type="button" aria-disabled="true" aria-describedby="conv-why" class="{row} text-muted"><ArrowLeftRight class="size-5" aria-hidden="true" /><span class="flex-1">{t('conv.row')}</span><Lock class="size-4" aria-hidden="true" /></button>
								<p id="conv-why" class="text-xs text-muted"><span class="font-semibold text-ink">{t('conv.blocked')}</span> {t(`conv.why_${transferBlock}` as 'conv.why_rule')}</p>
							{:else}
								<button type="button" aria-haspopup="dialog" class={row} onclick={() => (planDialog = 'transfer')}><ArrowLeftRight class="size-5 text-muted" aria-hidden="true" /><span class="flex-1">{t('conv.row')}</span><ChevronRight class="size-4 text-muted" aria-hidden="true" /></button>
								<p class="text-xs text-muted">{t('conv.hint')}</p>
							{/if}
						</div>
					{/if}

					{#if !more}
						<button type="button" class="flex min-h-11 w-full items-center justify-center gap-2 text-sm font-semibold text-muted" onclick={() => (more = true)}><ChevronDown class="size-4" aria-hidden="true" />{t('entry.show_more')}</button>
					{:else}
							<div class="space-y-5 pt-1">
							<fieldset disabled={!writable} class="min-w-0 space-y-5">
							{#if entry?.source?.startsWith('mcp:')}<p class="min-w-0 truncate text-sm text-muted" title={entry.source.slice(4)}>{t('entry.created_by_agent', { name: entry.source.slice(4) })}</p>{/if}{#if canEditReminder || reminderLocal || !entry}<div class="space-y-2"><p class={label}>{t('entry.repeat_remember')}</p>{#if canEditReminder}{#if reminderLocal}<div class="flex items-center rounded-lg bg-surface2 ring-1 ring-acc/50"><button bind:this={reminderTrigger} type="button" class="flex min-h-11 min-w-0 flex-1 items-center gap-3 pl-3 text-left text-sm font-semibold" onclick={() => (reminderOpen = true)}><BellRing class="size-5 text-acct" aria-hidden="true" /><span class="flex-1 truncate">{t('entry.remind_me', { when: reminderLabel })}</span></button><button type="button" class="grid size-11 place-items-center text-muted" aria-label={t('entry.remove_reminder')} onclick={clearReminder}><X class="size-4" aria-hidden="true" /></button></div>{:else}<button bind:this={reminderTrigger} type="button" aria-haspopup="dialog" aria-expanded={reminderOpen} class={row} onclick={() => (reminderOpen = true)}><BellRing class="size-5 text-muted" aria-hidden="true" /><span class="flex-1">{t('entry.no_reminder')}</span><ChevronDown class="size-4 text-muted" aria-hidden="true" /></button>{/if}{:else}<div class="flex min-h-11 items-center gap-3 rounded-lg bg-surface2 px-3 text-sm font-semibold"><BellRing class="size-5 text-acct" aria-hidden="true" /><span>{t('entry.remind_me', { when: reminderLabel })}</span></div>{/if}
							{#if !entry}
								<div class="space-y-2">
									<label class="{row} {foreign ? 'text-muted' : ''}"><input type="checkbox" aria-label={t('entry.repeat')} aria-describedby={foreign ? 'cur-why-rep' : undefined} disabled={foreign} bind:checked={repeat} /><span class="flex-1">{t('entry.repeat')}</span>{#if foreign}<Lock class="size-4" aria-hidden="true" />{/if}</label>
									{#if foreign}<p id="cur-why-rep" class="text-xs text-muted"><span class="font-semibold text-ink">{t('cur.not_available')}</span> {t('cur.choose_account', { account: currency })}</p>{/if}
									{#if repeat}<div class="grid grid-cols-2 gap-2"><label class="text-sm"><span class="mb-1 block text-xs text-muted">{t('entry.repeat_frequency')}</span><select aria-label={t('entry.repeat_frequency')} class="min-h-11 w-full rounded-lg bg-surface2 px-3" bind:value={repeatFreq}><option value="monthly">{t('entry.repeat_monthly')}</option><option value="weekly">{t('entry.repeat_weekly')}</option><option value="yearly">{t('entry.repeat_yearly')}</option></select></label><label class="text-sm"><span class="mb-1 block text-xs text-muted">{t('entry.repeat_interval')}</span><input aria-label={t('entry.repeat_interval')} type="number" min="1" max="120" class="num min-h-11 w-full rounded-lg bg-surface2 px-3" bind:value={repeatInterval} /></label><label class="text-sm"><span class="mb-1 block text-xs text-muted">{t('entry.repeat_end')}</span><input aria-label={t('entry.repeat_end')} type="date" class="num min-h-11 w-full rounded-lg bg-surface2 px-3" bind:value={repeatEnd} /></label><label class="flex min-h-11 items-end gap-2 pb-2 text-sm"><input type="checkbox" aria-label={t('entry.repeat_variable')} bind:checked={repeatVariable} />{t('entry.repeat_variable')}</label></div>{/if}
								</div>
							{/if}
</div>{/if}
							<div>
								<p class={label}>{t('entry.location')}</p>
								{#if location}
									<div class="flex items-center gap-2 text-sm"><LocateFixed class="size-5 text-acct" aria-hidden="true" /><span class="num flex-1">{location.lat.toFixed(4)}, {location.lon.toFixed(4)}{#if location.acc} · ±{location.acc} m{/if}</span>
										<button type="button" class="grid size-11 place-items-center text-muted" aria-label={t('entry.remove_location')} onclick={() => { location = null; locationChanged = true; }}><X class="size-4" aria-hidden="true" /></button></div>
								{:else}
									<button type="button" class="{row} min-h-12" onclick={locate}><LocateFixed class="size-5 text-acct" aria-hidden="true" /><span class="flex-1">{t('entry.use_location')}</span></button>
									{#if locationDenied}<p role="status" class="mt-2 text-xs text-muted">{t('entry.location_denied')}</p>{/if}
								{/if}
							</div>
							{#if entry && !offlineMode}<Attachments entryId={entry.id} {writable} onloaded={(has) => onattachments?.(entry.id, has)} />{/if}
							{#if entry && plain}
								<div class="space-y-2">
									{#if foreign}{@render lockedRow(Split, t('entry.split'), 'cur-why-split')}{:else}<button type="button" aria-expanded={splitting} class={row} onclick={() => (splitting = !splitting)}><Split class="size-5 text-muted" aria-hidden="true" /><span class="flex-1">{t('entry.split')}</span><ChevronRight class="size-4 text-muted" aria-hidden="true" /></button>{/if}
									{#if splitting}
										{#each parts as p, i (i)}
											<div class="grid grid-cols-2 gap-2 rounded-lg border border-line p-2">
												<input aria-label={t('entry.part_amount', { n: String(i + 1) })} inputmode="decimal" autocomplete="off" placeholder="0,00" class="num min-h-11 rounded-lg bg-surface2 px-3" bind:value={p.amount} />
												<select aria-label={t('entry.part_category', { n: String(i + 1) })} class="min-h-11 rounded-lg bg-surface2 px-3" bind:value={p.category_id}><option value="">{t('entries.no_category')}</option>{#each shown as c (c.id)}<option value={c.id}>{c.name}</option>{/each}</select>
												<input aria-label={t('entry.part_description', { n: String(i + 1) })} maxlength="500" class="col-span-2 min-h-11 rounded-lg bg-surface2 px-3" bind:value={p.description} />
											</div>
										{/each}
										<button type="button" class="{row} justify-center" onclick={() => parts.push({ amount: '', category_id: categoryId, description: '' })}><Plus class="size-4" aria-hidden="true" />{t('entry.add_part')}</button>
										{#if missing !== '0.0000'}<p role="status" class="num text-sm font-semibold text-exp">{t(missing.startsWith('-') ? 'entry.split_over' : 'entry.split_missing', { amount: missing.endsWith('00') ? formatMoney(missing.replace('-', '').slice(0, -2), currency, i18n.lang) : formatMoney(missing.replace('-', ''), currency, i18n.lang, 4) })}</p>{/if}
									{/if}
								</div>
							{/if}
							</fieldset>
							{#if deletable}<button type="button" class={deleteButton} disabled={saving || deleting} onclick={remove}>{t('common.delete')}</button>{/if}
						</div>
					{/if}
					{#if error}<p role="alert" class="text-exp">{error}</p>{/if}
				</div>
			</div>

			<div class="shrink-0 border-t border-line pt-3 lg:flex lg:flex-col lg:justify-end lg:border-r lg:border-t-0 lg:border-line lg:bg-surface">
				<div class="pb-4 {compact ? 'hidden lg:block' : ''}"><Keypad kind={kind} disabled={!writable || splitting || deleting} saveDisabled={!canSave} saving={saving} onkey={press} ondelete={() => (amountText = amountText.slice(0, -1))} /></div>
				{#if compact}
					<div class="p-4 lg:hidden"><button disabled={!canSave} class="inline-flex min-h-12 w-full items-center justify-center gap-2 rounded-xl font-semibold text-white disabled:opacity-50 {tone.bg}" aria-busy={saving}><Busy busy={saving} label={t('common.saving')}><Check class="size-5" aria-hidden="true" />{showPago && plazos ? t('inst.save') : t(kind === 'income' ? 'entry.save_income' : 'entry.save_expense')}</Busy></button></div>
				{/if}
			</div>
		</div>
	</form>
	{#if picker}<CurrencyPicker account={currency} value={typedCurrency} options={CURRENCIES} onpick={(c) => { if (c === typedCurrency) return; origCurrency = c === currency ? '' : c; originalCleared = !!seedOriginal && c === currency; recalcTried = false; recalcNote = ''; acctTouched = false; const back = !!seedOriginal && c === seedOriginal.original_currency; if (back) amountText = origTyped; acctText = back ? groupAmount(startAcct, i18n.lang) : ''; }} onclose={() => (picker = false)} />{/if}
	{#if planDialog === 'convert' && entry}<ConvertDialog {entry} onclose={() => (planDialog = null)} onconverted={planDone} />{/if}
	{#if planDialog === 'transfer' && entry}<ConvertToTransferDialog {entry} {accounts} onclose={() => (planDialog = null)} onconverted={transferDone} />{/if}
	{#if planDialog === 'payoff' && plan && entry && timezone}<PayoffDialog {plan} name={entry.description || entry.category?.name || ''} {timezone} onclose={() => (planDialog = null)} onpaid={planDone} />{/if}
	{#if planDialog === 'delete' && plan && entry}<DeletePlanDialog {plan} name={entry.description || entry.category?.name || ''} onclose={() => (planDialog = null)} ondeleted={planDone} />{/if}
	{#if planDialog === 'edit' && plan && entry}<EditPlanDialog {plan} {entry} categories={shown} {tags} oncreatetag={createTag} onclose={() => (planDialog = null)} onsaved={planDone} />{/if}
	{#if reminderOpen && timezone}<ReminderSheet {occurredLocal} {timezone} category={reminderCategory} value={reminderLocal} ondone={(value) => { reminderLocal = value ?? ''; reminderChanged = true; closeReminder(); }} onclose={closeReminder} />{/if}
</dialog>
