<script lang="ts">
	import { tick } from 'svelte';
	import { ArrowLeftRight, ChevronUp, Plus, TrendingDown, TrendingUp, X } from '@lucide/svelte';
	import { client, ok, type Schemas } from '#lib/api.ts';
	import { t } from '#lib/i18n.svelte.ts';
	import { me } from '#lib/me.svelte.ts';
	import { connectivity } from '#lib/connectivity.svelte.ts';
	import EntryForm from '#lib/EntryForm.svelte';
	import TransferForm from './TransferForm.svelte';

	type Kind = 'expense' | 'income';
	let { kind, shifted = false, onsaved }: { kind: Kind; shifted?: boolean; onsaved: () => void } = $props();
	let form = $state<Kind | 'transfer' | null>(null),
		menu = $state(false),
		accounts = $state<Schemas['AccountOut'][] | null>(null),
		fabBtn = $state<HTMLButtonElement>(),
		list = $state<HTMLUListElement>();
	let timer: ReturnType<typeof setTimeout> | undefined;
	// The click that ends a long press must not also trigger the tap action.
	let held = false;

	const writable = $derived((accounts ?? []).filter((a) => !a.archived && a.access !== 'view'));
	const offlineMode = $derived(typeof navigator !== 'undefined' && (!navigator.onLine || connectivity.status === 'offline' || connectivity.status === 'serverUnavailable'));
	const canTransfer = $derived(!offlineMode && writable.length >= 2);
	// Page kind nearest the button (first in the reversed column), the other kind next, transfer farthest.
	const other = $derived<Kind>(kind === 'income' ? 'expense' : 'income');
	const colour = (k: Kind) => (k === 'income' ? 'bg-incf' : 'bg-expf');

	// Fresh on every open; a failed load leaves the last answer (or null) so the next open tries again.
	let loading: Promise<void> | undefined;
	const load = () =>
		(loading ??= ok(client.GET('/accounts'))
			.then((a) => void (accounts = a))
			.catch(() => {})
			.finally(() => (loading = undefined)));
	async function openMenu() {
		if (menu) return;
		menu = true;
		void load();
		await tick();
		(list?.querySelector('button') as HTMLElement | null)?.focus();
	}
	function closeMenu(refocus = true) {
		menu = false;
		if (refocus) fabBtn?.focus();
	}
	const start = () => {
		held = false;
		clearTimeout(timer);
		timer = setTimeout(() => {
			if (menu) return;
			held = true;
			void openMenu();
		}, 450);
		// On the window: the finger may lift elsewhere. A click on the button (if any) follows at once, then the flag clears.
		for (const type of ['pointerup', 'pointercancel']) window.addEventListener(type, release);
	};
	const release = () => {
		clearTimeout(timer);
		for (const type of ['pointerup', 'pointercancel']) window.removeEventListener(type, release);
		setTimeout(() => (held = false), 50);
	};
	async function pick(next: Kind | 'transfer') {
		if (next === 'transfer') {
			if (!accounts) await load();
			if (!canTransfer) return;
		}
		closeMenu(false);
		form = next;
	}
	function keydown(e: KeyboardEvent) {
		if (e.key === 'ArrowUp' || (e.key === 'Enter' && e.shiftKey)) {
			e.preventDefault();
			void openMenu();
		}
	}
	function menuKey(e: KeyboardEvent) {
		if (e.key === 'Escape') {
			e.stopPropagation();
			closeMenu();
			return;
		}
		const items = [...list!.querySelectorAll('button')];
		const i = items.indexOf(document.activeElement as HTMLButtonElement);
		// The column is reversed, so ArrowUp goes to the next item in the DOM.
		const step = e.key === 'ArrowUp' ? 1 : e.key === 'ArrowDown' ? -1 : 0;
		if (step && i >= 0) {
			e.preventDefault();
			items[(i + step + items.length) % items.length].focus();
		}
	}
	function leave(e: FocusEvent) {
		// A null relatedTarget is also what Safari and Firefox on Mac report when a button is tapped: not a leave.
		const to = e.relatedTarget as Node | null;
		if (menu && to && !(e.currentTarget as HTMLElement).contains(to)) closeMenu(false);
	}
	// Below lg the button sits on the user's side; from lg up it is always right. Full class strings so Tailwind sees them.
	const left = $derived(me.fabSide === 'left');
	const item = $derived(`flex items-center gap-3 text-left ${left ? 'lg:flex-row-reverse' : 'flex-row-reverse'}`);
	const dot = 'grid size-12 shrink-0 place-items-center rounded-full text-white shadow-lg shadow-black/30';
	const pill = 'flex min-h-11 flex-col justify-center rounded-full border border-line bg-surface px-4 text-ink shadow-lg shadow-black/20';
</script>

{#if menu}<div class="absolute inset-0 z-10 bg-scrim" aria-hidden="true" onclick={() => closeMenu()}></div>{/if}
<!-- svelte-ignore a11y_no_static_element_interactions -->
<div
	class="group absolute bottom-5 z-20 flex flex-col-reverse gap-4 {left ? 'left-4 items-start lg:left-auto lg:items-end' : 'right-4 items-end'} {shifted ? 'lg:right-[444px]' : 'lg:right-6'}"
	onfocusout={leave}
	onkeydown={(e) => menu && menuKey(e)}
>
	<div class="relative">
		<button
			bind:this={fabBtn}
			type="button"
			aria-label={t('fab.open')}
			aria-haspopup="menu"
			aria-expanded={menu}
			onclick={() => (held ? (held = false) : menu ? closeMenu() : (form = kind))}
			onpointerdown={start}
			onpointerleave={() => clearTimeout(timer)}
			oncontextmenu={(e) => {
				e.preventDefault();
				void openMenu();
			}}
			onkeydown={keydown}
			class="grid size-14 select-none place-items-center rounded-full text-white shadow-lg shadow-black/30 [-webkit-touch-callout:none] {colour(kind)} {menu ? 'ring-4 ring-white/20' : ''}"
		>
			{#if menu}<X class="size-7" aria-hidden="true" />{:else}<Plus class="size-7" aria-hidden="true" />{/if}
		</button>
		{#if !menu}
			<span aria-hidden="true" class="absolute -right-1 -top-1 grid size-6 place-items-center rounded-full border border-line bg-surface text-ink shadow"><ChevronUp class="size-4" /></span>
			<span role="tooltip" class="pointer-events-none absolute right-full top-1/2 mr-3 hidden -translate-y-1/2 whitespace-nowrap rounded-lg bg-ink px-3 py-2 text-xs text-bg shadow-lg group-focus-within:hidden lg:group-hover:block">{t(kind === 'income' ? 'fab.hint_income' : 'fab.hint_expense')}</span>
		{/if}
	</div>
	{#if menu}
		<ul bind:this={list} role="menu" aria-label={t('fab.menu')} class="flex flex-col-reverse gap-3 {left ? 'items-start pl-1 lg:items-end lg:pl-0 lg:pr-1' : 'items-end pr-1'}">
			{#each [kind, other] as k (k)}
				<li role="none">
					<button type="button" role="menuitem" class={item} onclick={() => pick(k)}>
						<span class="{dot} {colour(k)}">{#if k === 'income'}<TrendingUp class="size-6" aria-hidden="true" />{:else}<TrendingDown class="size-6" aria-hidden="true" />{/if}</span>
						<span class={pill}><span class="text-[15px] font-semibold leading-tight">{t(k === 'income' ? 'fab.income' : 'fab.expense')}</span>{#if k === kind}<span class="text-xs leading-tight text-muted">{t('fab.default_here')}</span>{/if}</span>
					</button>
				</li>
			{/each}
			<li role="none">
				<button type="button" role="menuitem" disabled={!canTransfer} aria-disabled={!canTransfer} class="{item} {canTransfer ? '' : 'opacity-60'}" onclick={() => pick('transfer')}>
					<span class="{dot} bg-[#475569]"><ArrowLeftRight class="size-6" aria-hidden="true" /></span>
					<span class={pill}><span class="text-[15px] font-semibold leading-tight">{t('fab.transfer')}</span><span class="text-xs leading-tight text-muted">{t(offlineMode ? 'offline.read_only' : accounts && !canTransfer ? 'fab.transfer_need' : 'fab.transfer_sub')}</span></span>
				</button>
			</li>
		</ul>
	{/if}
</div>
{#if form === 'transfer'}
	<TransferForm accounts={writable} timezone={me.timezone} onclose={() => (form = null)} {onsaved} />
{:else if form}
	<EntryForm kind={form} {onsaved} onclose={() => (form = null)} />
{/if}
