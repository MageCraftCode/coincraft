<script lang="ts">
	import Busy from '#lib/ui/Busy.svelte';
	import { tick, untrack } from 'svelte';
	import { BellRing, Calendar, CalendarClock, Check, ChevronDown, ChevronRight, Clock, Landmark, LocateFixed, Plus, Split, X } from '@lucide/svelte';
	import Attachments from '#lib/Attachments.svelte';
	import { ApiError, client, codeOf, ok, type Schemas } from '#lib/api.ts';
	import { dateLabel, localInputNow } from '#lib/date.ts';
	import { errorText, i18n, t } from '#lib/i18n.svelte.ts';
		import { currencySymbol, difference, formatMoney, keypadParts, parseKeypad } from '#lib/money.ts';
	import { splitCuotas } from '#lib/installments.ts';
	import { connectivity } from '#lib/connectivity.svelte.ts';
	import { me } from '#lib/me.svelte.ts';
	import { rangeQuery } from '#lib/period.svelte.ts';
	import { cachedSnapshot } from '#lib/offline/repository.ts';
	import { offlineState } from '#lib/offline/state.svelte.ts';
	import CategoryGrid from '#lib/ui/CategoryGrid.svelte';
	import ConvertDialog from '#lib/ui/ConvertDialog.svelte';
	import DeletePlanDialog from '#lib/ui/DeletePlanDialog.svelte';
	import EditPlanDialog from '#lib/ui/EditPlanDialog.svelte';
	import InstallmentPicker from '#lib/ui/InstallmentPicker.svelte';
	import PayoffDialog from '#lib/ui/PayoffDialog.svelte';
	import PlanCard from '#lib/ui/PlanCard.svelte';
	import Keypad from '#lib/ui/Keypad.svelte';
	import ReminderSheet from '#lib/ui/ReminderSheet.svelte';
	import TagChips from '#lib/ui/TagChips.svelte';

	type Entry = Schemas['EntryOut'];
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
	const startAmount = seed.entry ? seed.entry.amount.replace(/^-/, '').replace(/(\.\d\d)\d*$/, '$1') : '';
	const key = crypto.randomUUID(); // one per opening: a retry after a lost response must not create a second entry
	let accounts = $state<Schemas['AccountOut'][]>([]),
		categories = $state<Schemas['CategoryOut'][]>([]),
		tags = $state<Schemas['TagOut'][]>([]),
		timezone = $state(''),
		loaded = $state(false),
		kind = $state(seed.kind),
		amountText = $state(startAmount),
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
		plan = $state<Schemas['PlanOut'] | null>(null),
		planDialog = $state<'convert' | 'payoff' | 'edit' | 'delete' | null>(null),
		splitting = $state(false),
		parts = $state([
			{ amount: '', category_id: '', description: '' },
			{ amount: '', category_id: '', description: '' }
		]),
		error = $state(''),
		saving = $state(false);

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
	const validAmount = $derived(amount !== null && amount !== '0.00');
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
	// The keypad gives way to the Save button whenever the form has more to scroll through.
	const compact = $derived(more || (showPago && plazos) || !!entry?.installment);
	const canSave = $derived(writable && !saving && !!accountId && !!date && !!time && validAmount && repeatOk && (!splitting || splitOk) && (!(showPago && plazos) || !!splitCuotas(amount ?? '', instN)));
	const occurredLocal = $derived(`${date}T${time}`);
	const reminderCategory = $derived(categories.find((category) => category.id === categoryId)?.name ?? entry?.category?.name ?? t('entries.no_category'));
	const reminderLabel = $derived(reminderChanged ? reminderLocal.slice(8, 10) + '/' + reminderLocal.slice(5, 7) + '/' + reminderLocal.slice(2, 4) + ' ' + reminderLocal.slice(11, 16) : entry?.remind_at ?? '');
	const canEditReminder = $derived(!entry || entry.created_by_me);
	const title = $derived(entry ? t('entries.edit') : kind === 'expense' ? t('entries.new_expense') : t('entries.new_income'));
	const tone = $derived(kind === 'income' ? { bg: 'bg-incf', border: 'border-incf' } : { bg: 'bg-expf', border: 'border-expf' });
	const display = $derived(keypadParts(amountText, i18n.lang));
	const pick = (e: Event) => (e.currentTarget as HTMLInputElement).showPicker?.();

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
				result = await ok(client.PATCH('/entries/{id}', { params: { path: { id: entry.id } }, body: { amount: amountText === startAmount ? undefined : amount, ...(accountId === entry.account_id ? {} : { account_id: accountId }), category_id: categoryId || null, tag_ids: tagIds, ...(date === seed.date && time === seed.time ? {} : { occurred_at }), ...(reminderChanged ? { remind_at: reminderLocal || null } : {}), description, location: locationChanged ? locationBody() : undefined } }));
			} else {
				result = await ok(client.POST('/entries', { body: { kind, amount: amount!, account_id: accountId, category_id: categoryId || undefined, tag_ids: tagIds, occurred_at, ...(reminderLocal ? { remind_at: reminderLocal } : {}), ...(repeat ? { repeat: { freq: repeatFreq, interval: repeatInterval, end_date: repeatEnd || null, variable: repeatVariable } } : {}), description, location: locationBody(), idempotency_key: key, ...(showPago && plazos ? { installments: instN } : {}) } }));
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
		if (offlineMode || !entry || !confirm(t('entries.delete_confirm'))) return;
		error = '';
		try {
			await ok(client.DELETE('/entries/{id}', { params: { path: { id: entry.id } } }));
			await onsaved(entry);
			dialog.close();
		} catch (err) {
			error = errorText(codeOf(err));
		}
	}

	// Plan actions end the same way: the list reloads and the sheet closes.
	async function planDone() {
		planDialog = null;
		if (entry) await onsaved(entry);
		dialog.close();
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

	const row = 'flex min-h-11 w-full items-center gap-3 rounded-lg bg-surface2 px-3 text-left text-sm';
	const label = 'mb-2 text-xs font-semibold uppercase tracking-wide text-muted';
</script>

<dialog bind:this={dialog} aria-label={title} {onclose} oncancel={(event) => { if (reminderOpen) { event.preventDefault(); closeReminder(); } }} class="m-auto h-full max-h-none w-full max-w-none overflow-hidden bg-bg p-0 text-ink backdrop:bg-scrim open:flex open:flex-col lg:h-auto lg:max-h-[92vh] lg:max-w-[860px] lg:rounded-2xl lg:border lg:border-line lg:shadow-2xl">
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
					<div class="flex items-end justify-between gap-3 border-b-2 pb-2 {tone.border}">
						<div class="relative flex min-w-0 items-baseline gap-2 text-4xl font-semibold focus-within:rounded focus-within:outline focus-within:outline-2 focus-within:outline-acct {kind === 'income' ? 'text-inc' : 'text-exp'}">
							<span class="num" aria-hidden="true">{currencySymbol(currency)}</span>
							<!-- The input holds the raw keypad buffer; this label is its formatted face. -->
							<span class="num truncate" aria-hidden="true">{display.int}{#if display.sep}<span class="text-2xl {amountText.includes(',') || amountText.includes('.') ? '' : 'opacity-50'}">{display.sep}{display.dec}</span>{/if}</span>
							<input aria-label={t('entries.amount')} aria-invalid={!!amountText && !amount} inputmode={compact ? 'decimal' : 'none'} autocomplete="off" maxlength="15" readonly={!writable || splitting} class="num absolute inset-0 w-full min-w-0 bg-transparent text-transparent caret-transparent outline-none" bind:value={amountText} />
						</div>
						<span class="inline-flex min-h-10 items-center rounded-lg bg-surface2 px-3 text-sm font-semibold">{currency}</span>
					</div>
					<p class="mt-1.5 h-4 text-xs text-muted">{amountText && !amount ? errorText('invalid_amount') : entry?.installment && entry.installment.no > 0 ? t('inst.sub', { currency, no: String(entry.installment.no), n: String(entry.installment.n) }) : showPago && plazos ? t('inst.total_in', { currency }) : t(kind === 'income' ? 'entry.income_in' : 'entry.expense_in', { currency })}</p>
					<input aria-label={t('entries.description')} placeholder={t('entries.description')} maxlength="500" readonly={!writable} class="mt-5 min-h-11 w-full rounded-lg bg-surface2 px-3 text-sm" bind:value={description} />
					{#if description.length >= 450}<p class="num mt-1 text-right text-xs text-muted">{description.length}/500</p>{/if}
				</div>
			</div>

			<div class="min-h-0 flex-1 overflow-y-auto lg:col-start-2 lg:row-span-2 lg:row-start-1">
				<fieldset disabled={!writable} class="min-w-0 space-y-4 px-4 py-3 lg:px-6 lg:py-5">
					{#if loaded && !plain}<p>{t('entries.read_only')}</p>{:else if loaded && entry && !writable}<p>{t('entries.view_only')}</p>{/if}
					{#if loaded && !entry && !choices.length}<p role="alert" class="text-exp">{t('entry.no_account')}</p>{/if}
					{#if entry?.installment}<div><p class={label}>{t('inst.plan_section')}</p><PlanCard {entry} {plan} {writable} onpayoff={() => (planDialog = 'payoff')} onedit={() => (planDialog = 'edit')} ondelete={() => (planDialog = 'delete')} onundo={undoPayoff} /></div>{/if}
					<div><p class={label}>{t('entries.category')}</p>{#if loaded && entry?.category && !writable}<p>{entry.category.original && entry.category.owner ? `${entry.category.original} · ${entry.category.owner}` : entry.category.name}</p>{:else}<CategoryGrid categories={shown} bind:value={categoryId} />{/if}{#if entry?.installment && entry.installment.no > 0 && categoryId !== (entry.category?.id ?? '')}<p class="mt-2 text-xs text-muted">{t('inst.cat_future')}</p>{/if}</div>
					<div><p class={label}>{t('entries.tags')}</p><TagChips {tags} bind:selected={tagIds} oncreate={createTag} /></div>
					<div class="space-y-2">
						<p class={label}>{t('entry.account_date')}</p>
						{#if entry?.original_amount && entry.original_currency}<p class={row}><span class="flex-1 text-muted">{t('entry.original')}</span><span class="num" data-testid="entry-original">{formatMoney(entry.original_amount, entry.original_currency, i18n.lang)}</span></p>{/if}
						<label class="{row} relative focus-within:outline focus-within:outline-2 focus-within:outline-acct"><Landmark class="size-5 text-muted" aria-hidden="true" />
							<select aria-label={t('entries.account')} required disabled={(!!entry && !movable) || !writable} class="-mr-3 min-h-11 min-w-0 flex-1 appearance-none bg-transparent pr-9 !outline-none" bind:value={accountId}>{#each choices as a (a.id)}<option value={a.id}>{a.name} · {a.currency}</option>{/each}</select>
							<ChevronDown class="pointer-events-none absolute right-3 size-4 text-muted" aria-hidden="true" />
						</label>
						{#if ruleOwed}<p class="text-xs text-muted">{t('entry.account_on_rule')}</p>{/if}
						<div class="grid grid-cols-2 gap-2">
							<label class="{row} relative focus-within:outline focus-within:outline-2 focus-within:outline-acct"><Calendar class="size-5 text-muted" aria-hidden="true" /><span class="num flex-1" aria-hidden="true">{dateLabel(date, i18n.lang)}</span><input type="date" required aria-label={t('entry.date')} class="absolute inset-0 size-full cursor-pointer opacity-0" onclick={pick} bind:value={date} /></label>
							<label class="{row} relative focus-within:outline focus-within:outline-2 focus-within:outline-acct"><Clock class="size-5 text-muted" aria-hidden="true" /><span class="num flex-1" aria-hidden="true">{time}</span><input type="time" required aria-label={t('entry.time')} class="absolute inset-0 size-full cursor-pointer opacity-0" onclick={pick} bind:value={time} /></label>
						</div>
					</div>

					{#if showPago}
						<div class="space-y-2">
							<p class={label}>{t('inst.section')}</p>
							<div class="space-y-3">
								<button type="button" role="switch" aria-checked={plazos} aria-label={t('inst.toggle')} class="{row} focus-visible:ring-2 focus-visible:ring-acc" onclick={() => (plazos = !plazos)}>
									<CalendarClock class="size-5 text-acct" aria-hidden="true" /><span class="flex-1 font-semibold">{t('inst.toggle')} <span class="font-normal text-muted">· {t('inst.rate0')}</span></span>
									<span class="relative h-6 w-11 shrink-0 rounded-full {plazos ? 'bg-incf' : 'border border-line bg-surface'}" aria-hidden="true"><span class="absolute top-0.5 size-5 rounded-full bg-white shadow {plazos ? 'right-0.5' : 'left-0.5'}"></span></span>
								</button>
								{#if plazos}<InstallmentPicker bind:n={instN} total={amount} {currency} first={date} range="range_new" />{/if}
							</div>
						</div>
					{:else if canConvert}
						<div class="space-y-2"><p class={label}>{t('inst.convert_section')}</p><button type="button" aria-haspopup="dialog" class={row} onclick={() => (planDialog = 'convert')}><CalendarClock class="size-5 text-muted" aria-hidden="true" /><span class="flex-1">{t('inst.convert_row')}</span><ChevronRight class="size-4 text-muted" aria-hidden="true" /></button></div>
					{/if}

					{#if !more}
						<button type="button" class="flex min-h-11 w-full items-center justify-center gap-2 text-sm font-semibold text-muted" onclick={() => (more = true)}><ChevronDown class="size-4" aria-hidden="true" />{t('entry.show_more')}</button>
					{:else}
							<div class="space-y-5 pt-1">
							{#if entry?.source?.startsWith('mcp:')}<p class="min-w-0 truncate text-sm text-muted" title={entry.source.slice(4)}>{t('entry.created_by_agent', { name: entry.source.slice(4) })}</p>{/if}{#if canEditReminder || reminderLocal || !entry}<div class="space-y-2"><p class={label}>{t('entry.repeat_remember')}</p>{#if canEditReminder}{#if reminderLocal}<div class="flex items-center rounded-lg bg-surface2 ring-1 ring-acc/50"><button bind:this={reminderTrigger} type="button" class="flex min-h-11 min-w-0 flex-1 items-center gap-3 pl-3 text-left text-sm font-semibold" onclick={() => (reminderOpen = true)}><BellRing class="size-5 text-acct" aria-hidden="true" /><span class="flex-1 truncate">{t('entry.remind_me', { when: reminderLabel })}</span></button><button type="button" class="grid size-11 place-items-center text-muted" aria-label={t('entry.remove_reminder')} onclick={clearReminder}><X class="size-4" aria-hidden="true" /></button></div>{:else}<button bind:this={reminderTrigger} type="button" aria-haspopup="dialog" aria-expanded={reminderOpen} class={row} onclick={() => (reminderOpen = true)}><BellRing class="size-5 text-muted" aria-hidden="true" /><span class="flex-1">{t('entry.no_reminder')}</span><ChevronDown class="size-4 text-muted" aria-hidden="true" /></button>{/if}{:else}<div class="flex min-h-11 items-center gap-3 rounded-lg bg-surface2 px-3 text-sm font-semibold"><BellRing class="size-5 text-acct" aria-hidden="true" /><span>{t('entry.remind_me', { when: reminderLabel })}</span></div>{/if}
							{#if !entry}
								<div class="space-y-2">
									<label class={row}><input type="checkbox" aria-label={t('entry.repeat')} bind:checked={repeat} /><span class="flex-1">{t('entry.repeat')}</span></label>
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
									<button type="button" aria-expanded={splitting} class={row} onclick={() => (splitting = !splitting)}><Split class="size-5 text-muted" aria-hidden="true" /><span class="flex-1">{t('entry.split')}</span><ChevronRight class="size-4 text-muted" aria-hidden="true" /></button>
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
							{#if entry && writable && !entry.installment}<button type="button" class="min-h-11 w-full rounded-lg border border-exp text-exp" onclick={remove}>{t('common.delete')}</button>{/if}
						</div>
					{/if}
					{#if error}<p role="alert" class="text-exp">{error}</p>{/if}
				</fieldset>
			</div>

			<div class="shrink-0 border-t border-line pt-3 lg:flex lg:flex-col lg:justify-end lg:border-r lg:border-t-0 lg:border-line lg:bg-surface">
				<div class="pb-4 {compact ? 'hidden lg:block' : ''}"><Keypad kind={kind} disabled={!writable || splitting} saveDisabled={!canSave} saving={saving} onkey={press} ondelete={() => (amountText = amountText.slice(0, -1))} /></div>
				{#if compact}
					<div class="p-4 lg:hidden"><button disabled={!canSave} class="inline-flex min-h-12 w-full items-center justify-center gap-2 rounded-xl font-semibold text-white disabled:opacity-50 {tone.bg}" aria-busy={saving}><Busy busy={saving} label={t('common.saving')}><Check class="size-5" aria-hidden="true" />{showPago && plazos ? t('inst.save') : t(kind === 'income' ? 'entry.save_income' : 'entry.save_expense')}</Busy></button></div>
				{/if}
			</div>
		</div>
	</form>
	{#if planDialog === 'convert' && entry}<ConvertDialog {entry} onclose={() => (planDialog = null)} onconverted={planDone} />{/if}
	{#if planDialog === 'payoff' && plan && entry && timezone}<PayoffDialog {plan} name={entry.description || entry.category?.name || ''} {timezone} onclose={() => (planDialog = null)} onpaid={planDone} />{/if}
	{#if planDialog === 'delete' && plan && entry}<DeletePlanDialog {plan} name={entry.description || entry.category?.name || ''} onclose={() => (planDialog = null)} ondeleted={planDone} />{/if}
	{#if planDialog === 'edit' && plan && entry}<EditPlanDialog {plan} {entry} categories={shown} {tags} oncreatetag={createTag} onclose={() => (planDialog = null)} onsaved={planDone} />{/if}
	{#if reminderOpen && timezone}<ReminderSheet {occurredLocal} {timezone} category={reminderCategory} value={reminderLocal} ondone={(value) => { reminderLocal = value ?? ''; reminderChanged = true; closeReminder(); }} onclose={closeReminder} />{/if}
</dialog>
