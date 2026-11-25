<script lang="ts" generics="T extends { id: string; name: string }">
	import { tick, type Snippet } from 'svelte';
	import { ChevronDown, ChevronUp, GripVertical } from '@lucide/svelte';
	import { t } from '#lib/i18n.svelte.ts';

	let {
		items,
		onreorder,
		listClass = '',
		rowClass = () => '',
		disabled = false,
		children,
		trailing
	}: {
		items: T[];
		/** The whole list in its new order; the parent saves it (and reverts on failure). */
		onreorder: (next: T[]) => void;
		listClass?: string;
		rowClass?: (item: T) => string;
		disabled?: boolean;
		/** Row content between the grip and the arrows; brings its own `min-w-0 flex-1`. */
		children: Snippet<[T]>;
		/** After the arrows (e.g. a switch). */
		trailing?: Snippet<[T]>;
	} = $props();

	// While dragging, the list shows `drag.order`; the dragged row floats at `top` over a dashed slot.
	let drag = $state<{ id: string; order: T[]; top: number; height: number; grab: number } | null>(null);
	const hintId = `sortable-hint-${Math.random().toString(36).slice(2)}`;
	let ul = $state<HTMLUListElement>();
	const view = $derived(drag?.order ?? items);

	function move(from: number, to: number) {
		if (to < 0 || to >= items.length) return;
		const next = [...items];
		next.splice(to, 0, next.splice(from, 1)[0]);
		onreorder(next);
	}

	function start(e: PointerEvent, item: T) {
		if (e.button !== 0 || !ul) return;
		const li = (e.currentTarget as HTMLElement).closest('li')!;
		const box = li.getBoundingClientRect();
		(e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
		drag = { id: item.id, order: items, top: box.top - ul.getBoundingClientRect().top, height: box.height, grab: e.clientY - box.top };
	}
	function over(e: PointerEvent) {
		if (!drag || !ul) return;
		const top = e.clientY - drag.grab;
		// Slot = number of other rows whose middle is above the dragged row's middle.
		const mid = top + drag.height / 2;
		const above = [...ul.querySelectorAll<HTMLElement>(':scope > li[data-id]')].filter((li) => li.dataset.id !== drag!.id && li.getBoundingClientRect().top + li.offsetHeight / 2 < mid).length;
		const rest = drag.order.filter((i) => i.id !== drag!.id);
		const self = drag.order.find((i) => i.id === drag!.id)!;
		rest.splice(above, 0, self);
		drag = { ...drag, order: rest, top: top - ul.getBoundingClientRect().top };
	}
	function end(commit: boolean) {
		if (!drag) return;
		const next = drag.order;
		drag = null;
		if (commit && next.some((it, i) => it.id !== items[i].id)) onreorder(next);
	}
	async function key(e: KeyboardEvent, i: number, id: string) {
		if (e.key !== 'ArrowUp' && e.key !== 'ArrowDown') return;
		e.preventDefault();
		move(i, i + (e.key === 'ArrowUp' ? -1 : 1));
		// The keyed row moves in the DOM and drops focus: put it back so the next arrow press works.
		await tick();
		ul?.querySelector<HTMLElement>(`li[data-id="${id}"] button`)?.focus();
	}
	const arrow = 'grid size-10 shrink-0 place-items-center rounded-lg text-muted disabled:opacity-30';
</script>

<span id={hintId} class="sr-only">{t('accounts.drag_hint')}</span>
<ul bind:this={ul} class="relative flex flex-col {listClass}">
	{#each view as item, i (item.id)}
		{@const dragged = drag?.id === item.id}
		{#if dragged}<li aria-hidden="true" style="height:{drag!.height}px" class="rounded-xl border-2 border-dashed border-acc/70 bg-acc/10"></li>{/if}
		<li
			data-id={item.id}
			class="flex items-center gap-2 {rowClass(item)} {dragged ? 'absolute inset-x-0 z-10 rounded-xl border border-acc bg-surface2 shadow-2xl ring-2 ring-acc/50' : ''}"
			style={dragged ? `top:${drag!.top}px` : undefined}
		>
			<button
				type="button"
				{disabled}
				class="grid h-11 w-10 shrink-0 cursor-grab touch-none place-items-center text-muted disabled:cursor-default disabled:opacity-30 {dragged ? 'text-ink' : ''}"
				aria-label={t('accounts.drag', { name: item.name })}
				aria-describedby={hintId}
				onpointerdown={(e) => start(e, item)}
				onpointermove={over}
				onpointerup={() => end(true)}
				onpointercancel={() => end(false)}
				onkeydown={(e) => key(e, i, item.id)}
			><GripVertical class="size-5" aria-hidden="true" /></button>
			{@render children(item)}
			<span class="flex shrink-0">
				<button type="button" class={arrow} disabled={disabled || i === 0} aria-label={t('accounts.move_up', { name: item.name })} onclick={() => move(i, i - 1)}><ChevronUp class="size-5" aria-hidden="true" /></button>
				<button type="button" class={arrow} disabled={disabled || i === view.length - 1} aria-label={t('accounts.move_down', { name: item.name })} onclick={() => move(i, i + 1)}><ChevronDown class="size-5" aria-hidden="true" /></button>
			</span>
			{@render trailing?.(item)}
		</li>
	{/each}
</ul>
