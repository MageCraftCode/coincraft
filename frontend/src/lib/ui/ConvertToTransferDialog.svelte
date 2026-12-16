<script lang="ts">
	import Busy from '#lib/ui/Busy.svelte';
	import { ArrowLeftRight, ArrowRight, ChevronDown, CircleMinus, Info, Landmark, Lock, TriangleAlert } from '@lucide/svelte';
	import { client, codeOf, ok, type Schemas } from '#lib/api.ts';
	import { errorText, i18n, t } from '#lib/i18n.svelte.ts';
	import { formatMoney, parseKeypad, unsigned } from '#lib/money.ts';
	import { label, row } from './formStyles.ts';
	import PlanDialog from './PlanDialog.svelte';

	// Convert an existing expense into a transfer: the entry itself becomes the outgoing leg.
	let { entry, accounts, onconverted, onclose }: { entry: Schemas['EntryOut']; accounts: Schemas['AccountOut'][]; onconverted: () => void | Promise<void>; onclose: () => void } = $props();
	// Same list as the transfer form: accounts the user can write to, not archived, minus the source. No default.
	const choices = $derived(accounts.filter((a) => a.id !== entry.account_id && !a.archived && a.access !== 'view'));
	const source = $derived(accounts.find((a) => a.id === entry.account_id));
	let to = $state(''),
		received = $state(''),
		error = $state(''),
		info = $state(''),
		busy = $state(false);
	const dest = $derived(accounts.find((a) => a.id === to));
	const cross = $derived(!!dest && dest.currency !== entry.currency);
	const sent = $derived(unsigned(entry.amount));
	const receivedOk = $derived(parseKeypad(received.trim()));
	const valid = $derived(!!dest && (!cross || (!!receivedOk && /[1-9]/.test(receivedOk))));
	const gain = $derived(dest ? formatMoney(cross ? (receivedOk ?? '0') : sent, dest.currency, i18n.lang) : '');
	const lost = $derived([
		...(entry.category ? [t('conv.loses_category', { name: entry.category.name })] : []),
		...(entry.tags.length ? [t('conv.loses_tags', { names: entry.tags.map((tag) => tag.name).join(', ') })] : []),
		...(entry.original_amount ? [t('conv.loses_original')] : [])
	]);

	// The day's rate prefills the received amount; a stale answer for a previously chosen account is dropped.
	async function suggest(id: string) {
		received = '';
		const d = accounts.find((a) => a.id === id);
		if (!d || d.currency === entry.currency) return;
		try {
			const out = await ok(client.GET('/transfers/suggest', { params: { query: { from: entry.currency, to: d.currency, amount: sent, date: entry.occurred_local.slice(0, 10) } } }));
			if (to === id && out.amount && !received) received = out.amount;
		} catch {
			// no suggestion: the user types the amount
		}
	}
	async function convert() {
		if (!valid || busy) return;
		busy = true;
		error = '';
		info = '';
		try {
			await ok(client.POST('/entries/{id}/convert-to-transfer', { params: { path: { id: entry.id } }, body: { to_account: to, amount_to: cross ? receivedOk : undefined } }));
			await onconverted();
		} catch (err) {
			// Already converted: the goal is met, so it is information, not a failure.
			const code = codeOf(err);
			if (code === 'already_transfer') info = errorText(code);
			else error = errorText(code);
			busy = false;
		}
	}
</script>

{#snippet locked(name: string, value: string, extra = '')}
	<div><p class={label}>{name}</p><div class="{row} text-muted"><span class="num flex-1 text-ink {extra}">{value}</span><Lock class="size-4" aria-hidden="true" /></div><p class="mt-1.5 text-xs text-muted">{t('conv.unchanged')}</p></div>
{/snippet}

<PlanDialog wide title={t('conv.title')} {error} {onclose}>
	<p class="text-sm text-muted">{t('conv.intro')}</p>
	<div class="flex items-center gap-3 rounded-xl border border-line bg-bg p-3">
		<span class="min-w-0 flex-1"><span class="block truncate text-[15px] font-semibold">{entry.description || entry.category?.name || ''}</span><span class="num block text-xs text-muted">{entry.when}</span></span>
		<span class="num font-semibold text-exp">{formatMoney(sent, entry.currency, i18n.lang)}</span>
	</div>
	<div><p class={label}>{t('conv.from')}</p><div class="{row} text-muted"><Landmark class="size-5" aria-hidden="true" /><span class="flex-1 text-ink">{source?.name ?? ''} · {entry.currency}</span><Lock class="size-4" aria-hidden="true" /></div><p class="mt-1.5 text-xs text-muted">{t('conv.unchanged')}</p></div>
	<div>
		<label for="conv-to" class="{label} block">{t('conv.to')}</label>
		<div class="{row} relative focus-within:outline focus-within:outline-2 focus-within:outline-acct"><Landmark class="size-5 text-muted" aria-hidden="true" />
			<select id="conv-to" class="-mr-3 min-h-11 min-w-0 flex-1 appearance-none bg-transparent pr-9 !outline-none" bind:value={to} onchange={() => suggest(to)}>
				<option value="" disabled>{t('conv.to_pick')}</option>
				{#each choices as a (a.id)}<option value={a.id}>{a.name} · {a.currency}</option>{/each}
			</select>
			<ChevronDown class="pointer-events-none absolute right-3 size-4 text-muted" aria-hidden="true" />
		</div>
	</div>
	{#if cross && dest}
		{@render locked(t('conv.sent'), formatMoney(sent, entry.currency, i18n.lang))}
		<div>
			<label for="conv-recv" class="{label} block">{t('conv.received')}</label>
			<div class="flex min-h-11 items-center gap-3 rounded-lg bg-surface2 px-3 focus-within:outline focus-within:outline-2 focus-within:outline-acct">
				<input id="conv-recv" inputmode="decimal" autocomplete="off" bind:value={received} class="num min-h-11 min-w-0 flex-1 bg-transparent text-lg font-semibold !outline-none" />
				<span class="text-sm font-semibold">{dest.currency}</span>
			</div>
			<p class="mt-1.5 text-xs text-muted">{t('conv.suggested')}</p>
		</div>
	{/if}
	{@render locked(t('conv.when'), entry.when)}
	{#if info}<p role="status" class="flex items-start gap-2 rounded-lg bg-surface2 px-3 py-2.5 text-sm"><Info class="mt-0.5 size-4 shrink-0 text-acct" aria-hidden="true" />{info}</p>{/if}
	<section aria-labelledby="conv-changes" class="rounded-xl bg-surface2 p-3">
		<h4 id="conv-changes" class="mb-2 text-sm font-semibold">{t('conv.changes')}</h4>
		{#if !dest}
			<p class="text-sm text-muted">{t('conv.pick_first')}</p>
		{:else}
			<ul class="space-y-2.5 text-sm">
				<li class="flex items-start gap-3"><CircleMinus class="mt-0.5 size-5 shrink-0 text-muted" aria-hidden="true" /><span>{t('conv.ch_spending')}</span></li>
				<li class="flex items-start gap-3"><Landmark class="mt-0.5 size-5 shrink-0 text-muted" aria-hidden="true" /><span>{t('conv.ch_source', { account: source?.name ?? '', amount: formatMoney(sent, entry.currency, i18n.lang) })}</span></li>
				<li class="flex items-start gap-3"><ArrowRight class="mt-0.5 size-5 shrink-0 text-inc" aria-hidden="true" /><span>{t('conv.ch_dest', { account: dest.name, amount: gain })}</span></li>
			</ul>
			{#if lost.length}<div class="mt-3 flex items-start gap-3 rounded-lg border border-warn px-3 py-2.5"><TriangleAlert class="mt-0.5 size-5 shrink-0 text-warn" aria-hidden="true" /><p class="text-sm">{t('conv.loses', { what: lost.join(', ') })}</p></div>{/if}
			<p class="mt-3 text-xs text-muted">{t('conv.keeps')}</p>
		{/if}
	</section>
	{#snippet actions()}
		<button type="button" disabled={!valid || busy || !!info} class="inline-flex min-h-11 items-center justify-center gap-2 rounded-lg bg-acc px-4 text-sm font-semibold text-white disabled:opacity-55" onclick={convert} aria-busy={busy}><Busy {busy} label={t('common.working')}><ArrowLeftRight class="size-4" aria-hidden="true" />{t('conv.go')}</Busy></button>
	{/snippet}
</PlanDialog>
