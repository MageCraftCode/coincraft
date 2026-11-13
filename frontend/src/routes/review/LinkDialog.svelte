<script lang="ts">
	import { CalendarRange, CircleCheck, Clock, Info, Link, Plus, X } from '@lucide/svelte';
	import { client, codeOf, ok, type Schemas } from '#lib/api.ts';
	import { iconFor } from '#lib/categoryIcons.ts';
	import { errorText, i18n, t } from '#lib/i18n.svelte.ts';
	import { formatMoney } from '#lib/money.ts';
	import Busy from '#lib/ui/Busy.svelte';
	import Loader from '#lib/ui/Loader.svelte';

	// "Ligar a cobro planificado": one occurrence of the mail's account and kind takes the bank movement.
	type Candidate = Schemas['LinkCandidate'];
	let { item, onclose, onlinked }: { item: Schemas['ReviewItem']; onclose: () => void; onlinked: (c: Candidate) => void | Promise<void> } = $props();
	let dialog: HTMLDialogElement;
	let data = $state<Schemas['LinkCandidatesOut']>(),
		picked = $state<Candidate>(),
		remember = $state(false),
		error = $state(''),
		busy = $state(false);
	$effect(() => {
		dialog.showModal();
		ok(client.GET('/review/bank/{id}/link-candidates', { params: { path: { id: item.id } } }))
			.then((d) => (data = d))
			.catch((err) => (error = errorText(codeOf(err))));
	});

	const day = (d: string) => `${d.slice(8, 10)}/${d.slice(5, 7)}/${d.slice(2, 4)}`;
	const money = (amount: string, currency: string) => formatMoney(amount, currency, i18n.lang);
	const signed = (d: string, currency: string) => (d.startsWith('-') ? `−${money(d.slice(1), currency)}` : `+${money(d, currency)}`);
	const rel = (n: number) =>
		n === 0 ? t('rq.link.same_day') : n === -1 ? t('rq.link.day_before') : n === 1 ? t('rq.link.day_after') : t(n < 0 ? 'rq.link.days_before' : 'rq.link.days_after', { n: String(Math.abs(n)) });
	const key = (c: Candidate) => `${c.rule_id}|${c.occurrence_date}`;
	const mine = $derived(data?.candidates.filter((c) => c.linked) ?? []);
	const others = $derived(data?.candidates.filter((c) => !c.linked) ?? []);
	const bankAmount = $derived(money(item.amount ?? '0', item.currency ?? 'CRC'));
	const free = (c?: Candidate) => !!c && !c.linked && !c.linked_elsewhere;
	function pick(c: Candidate) {
		picked = c;
		// "always" starts on only for a charge no merchant rule has yet
		remember = free(c);
	}

	async function submit() {
		if (!picked) return;
		error = '';
		busy = true;
		try {
			await ok(client.POST('/review/bank/{id}/link', { params: { path: { id: item.id } }, body: { rule_id: picked.rule_id, occurrence_date: picked.occurrence_date, remember: remember && free(picked) } }));
			await onlinked(picked);
			dialog.close();
		} catch (err) {
			error = errorText(codeOf(err));
		} finally {
			busy = false;
		}
	}

	const btn = 'inline-flex min-h-11 items-center justify-center gap-2 rounded-lg px-4 text-sm font-semibold disabled:opacity-50';
</script>

{#snippet group(label: string, rows: Candidate[])}
	{#if rows.length}
		<section>
			<h4 class="flex items-baseline justify-between px-1 pb-1.5 pt-1 text-sm text-muted"><span>{label}</span><span class="num">{rows.length}</span></h4>
			<ul class="divide-y divide-line/60 overflow-hidden rounded-xl border border-line/60">
				{#each rows as c (key(c))}
					{@const Icon = iconFor(c.category_icon)}
					{@const on = !!picked && key(picked) === key(c)}
					<li>
						<label class="grid min-h-14 cursor-pointer grid-cols-[auto_auto_minmax(0,1fr)_auto] items-start gap-x-3 gap-y-1 px-3 py-3 {on ? 'bg-acc/10 ring-2 ring-inset ring-acc' : 'hover:bg-surface2'}">
							<input type="radio" name="occurrence" class="row-span-3 mt-2.5 size-5 shrink-0 accent-[var(--acc)]" checked={on} aria-label="{c.description} {day(c.occurrence_date)}" onchange={() => pick(c)} />
							<span class="row-span-3 grid size-10 shrink-0 place-items-center rounded-full text-white" style="background:{c.category_color ?? '#64748b'}"><Icon class="size-5" aria-hidden="true" /></span>
							<span class="flex min-w-0 flex-wrap items-center gap-x-1.5 gap-y-1 self-center"><span class="text-[15px] font-semibold">{c.description || c.category_name || t('entries.no_category')}</span>{#if c.variable}<span class="rounded-full bg-surface2 px-2 py-0.5 text-xs text-muted">{t('rq.link.variable')}</span>{/if}</span>
							<span class="num self-center font-semibold {data?.kind === 'income' ? 'text-inc' : 'text-exp'}">{money(c.amount, c.currency)}</span>
							<span class="num col-span-2 flex flex-wrap justify-between gap-x-3 text-xs text-muted"><span>{day(c.occurrence_date)} · {rel(c.days)}</span><span title={t('rq.link.diff_title')}>{signed(c.difference, c.currency)}</span></span>
							<span class="col-span-2 flex">
								{#if c.status === 'created'}<span class="inline-flex max-w-full items-center gap-1 rounded-full bg-budf/15 px-2 py-0.5 text-xs font-medium text-bud"><CircleCheck class="size-3.5 shrink-0" aria-hidden="true" /><span>{t('rq.link.created')}</span></span>
								{:else}<span class="inline-flex max-w-full items-center gap-1 rounded-full bg-surface2 px-2 py-0.5 text-xs font-medium text-muted"><Clock class="size-3.5 shrink-0" aria-hidden="true" /><span>{t('rq.link.pending')}</span></span>{/if}
							</span>
						</label>
					</li>
				{/each}
			</ul>
		</section>
	{/if}
{/snippet}

{#snippet note(text: string)}
	<p class="flex gap-2 rounded-lg bg-surface2 px-3 py-2 text-xs text-muted"><Info class="mt-0.5 size-4 shrink-0" aria-hidden="true" /><span class="num">{text}</span></p>
{/snippet}

<dialog bind:this={dialog} aria-labelledby="link-title" {onclose} onclick={(e) => e.target === dialog && dialog.close()} class="m-auto max-h-[calc(100dvh-2rem)] w-[calc(100%-2rem)] max-w-lg rounded-xl border border-line bg-surface p-0 text-ink shadow-2xl backdrop:bg-scrim open:flex open:flex-col">
	<div class="flex shrink-0 items-center gap-1 px-5 pt-5 pb-2">
		<h3 id="link-title" class="min-w-0 flex-1 text-lg font-semibold">{t('rq.link.title')}</h3>
		<button type="button" class="-mr-2 grid size-11 place-items-center text-muted" aria-label={t('entry.close')} onclick={() => dialog.close()}><X class="size-5" aria-hidden="true" /></button>
	</div>
	<div class="min-h-0 flex-1 space-y-3 overflow-y-auto px-5 py-2">
		<div class="rounded-xl bg-surface2 px-3 py-2.5">
			<p class="break-words text-sm font-semibold">{item.merchant}</p>
			<p class="num text-sm"><span class="font-semibold {item.kind === 'income' ? 'text-inc' : 'text-exp'}">{bankAmount}</span> <span class="text-muted">· {(item.occurred ?? '').split(' ')[0]} · {item.bank} ····{item.digits} {item.currency}</span></p>
		</div>
		{#if !data}
			{#if !error}<Loader size="sm" label={t('common.loading')} />{/if}
		{:else}
			{#if data.account_name}<p class="text-xs text-muted">{t(data.kind === 'income' ? 'rq.link.scope_income' : 'rq.link.scope_expense', { account: data.account_name })}</p>{/if}
			{#if data.candidates.length}
				{@render group(t('rq.link.mine'), mine)}
				{@render group(t('rq.link.others'), others)}
			{:else}
				<div class="rounded-xl border border-dashed border-line px-4 py-8 text-center">
					<span class="mx-auto mb-3 grid size-12 place-items-center rounded-lg bg-surface2 text-acct"><CalendarRange class="size-6" aria-hidden="true" /></span>
					<p class="text-[15px] font-semibold">{t('rq.link.empty')}</p>
					<p class="mx-auto mt-1 max-w-xs text-xs text-muted">{t('rq.link.empty_note', { date: (item.occurred ?? '').split(' ')[0] })}</p>
					<a href="/planning" class="{btn} mt-4 border border-line"><Plus class="size-4" aria-hidden="true" />{t('rq.link.create_charge')}</a>
				</div>
			{/if}
		{/if}
	</div>
	<div class="flex shrink-0 flex-col gap-2 border-t border-line/60 px-5 py-3">
		{#if picked}
			<label class="flex items-start gap-3 py-1 text-sm {free(picked) ? 'cursor-pointer' : 'opacity-60'}">
				<input type="checkbox" class="mt-0.5 size-5 shrink-0 accent-[var(--acc)]" disabled={!free(picked)} bind:checked={remember} />
				<span><span class="block font-medium">{t('rq.link.remember')}</span><span class="block text-xs text-muted">{picked.linked ? t('rq.link.remember_done', { name: picked.description }) : picked.linked_elsewhere ? t('rq.link.remember_elsewhere', { name: picked.description }) : t('rq.link.remember_note')}</span></span>
			</label>
			{@render note(t(picked.variable ? 'rq.link.variable_note' : 'rq.link.fixed', { amount: bankAmount }))}
		{/if}
		{#if error}<p role="alert" class="text-sm text-exp">{error}</p>{/if}
		<div class="grid grid-cols-2 gap-2 sm:flex sm:justify-end">
			<button type="button" class="{btn} border border-line" onclick={() => dialog.close()}>{t('common.cancel')}</button>
			<button type="button" class="{btn} bg-acc text-white" disabled={!picked || busy} aria-busy={busy} onclick={submit}><Busy {busy} label={t('common.working')}><Link class="size-4" aria-hidden="true" />{t('rq.link.submit')}</Busy></button>
		</div>
	</div>
</dialog>
