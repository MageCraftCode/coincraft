<script lang="ts">
	import { CircleAlert, CircleCheck, Info, Lock, RotateCcw, ShieldCheck, Sparkles, Trash2, Check } from '@lucide/svelte';
	import { client, codeOf, ok, type Schemas } from '#lib/api.ts';
	import { errorText, t, type Key } from '#lib/i18n.svelte.ts';
	import Loader from '#lib/ui/Loader.svelte';
	import Busy from '#lib/ui/Busy.svelte';
	import { busyKey } from '#lib/busy.svelte.ts';
	const bz = busyKey();

	let { me }: { me: Schemas['MeOut'] } = $props();
	type Provider = 'anthropic' | 'openai' | 'compatible';
	const PROVIDERS: Provider[] = ['anthropic', 'openai', 'compatible'];

	let llm = $state<Schemas['LlmOut'] | null>(null),
		choice = $state<Provider>('anthropic'),
		key = $state(''),
		model = $state(''),
		tested = $state<Schemas['LlmTestOut'] | null>(null),
		error = $state(''),
		saved = $state(false),
		busy = $state(false),
		names = $state(''),
		namesSaved = $state(false);

	async function load() {
		llm = await ok(client.GET('/me/llm'));
		names = llm.holder_names;
		choice = (llm.provider as Provider | null) ?? (llm.endpoint_configured ? 'compatible' : 'anthropic');
		model = llm.model ?? '';
	}
	$effect(() => {
		void guard(load);
	});
	async function guard(f: () => Promise<unknown>) {
		error = '';
		busy = true;
		try {
			await f();
		} catch (err) {
			error = errorText(codeOf(err));
		} finally {
			busy = false;
		}
	}

	// A key is shared by Anthropic and OpenAI: switching between them needs a new one.
	// With no choice saved, a configured admin endpoint is what is in use, so that is "unchanged".
	const current = $derived(llm?.provider ?? (llm?.endpoint_configured ? 'compatible' : null)),
		dirty = $derived(!!llm && (choice !== current || key !== '' || (choice !== 'compatible' && model.trim() !== (llm.model ?? '')))),
		// Only the model of an already saved key may change without typing the key again.
		valid = $derived(choice === 'compatible' ? !!llm?.endpoint_configured : key !== '' || (!!llm?.set && llm.provider === choice));

	const persist = async () => {
		llm = await ok(client.PUT('/me/llm', { body: { provider: choice, key: choice === 'compatible' || !key ? null : key, model: choice === 'compatible' ? null : model.trim() } }));
		key = '';
		saved = true;
	};
	const save = (e: SubmitEvent) => {
		e.preventDefault();
		saved = false;
		return guard(persist);
	};
	// Probar tests what is saved: a pending change is saved first so the test is of what will be used.
	const test = () =>
		guard(async () => {
			tested = null;
			if (dirty && valid) await persist();
			tested = await ok(client.POST('/me/llm/test'));
		});
	const saveNames = (e: SubmitEvent) => {
		e.preventDefault();
		namesSaved = false;
		return guard(async () => {
			llm = await ok(client.PUT('/me/llm/names', { body: { names } }));
			names = llm.holder_names;
			namesSaved = true;
		});
	};
	const removeKey = () =>
		guard(async () => {
			llm = await ok(client.DELETE('/me/llm'));
			key = '';
			model = '';
			tested = null;
			saved = false;
			choice = llm.endpoint_configured ? 'compatible' : 'anthropic';
		});

	const card = 'rounded-xl border border-line/60 bg-surface p-4 lg:p-6';
	const btn = 'inline-flex min-h-11 items-center justify-center gap-2 rounded-lg px-4 text-sm font-semibold disabled:opacity-50';
	const field = 'min-h-11 w-full rounded-lg border border-line bg-surface2 px-3 text-[15px]';
	const label = (p: Provider): [Key, Key] => [`ai.p.${p}`, `ai.p.${p}_d`];
	const who = (p: string) => t(`ai.who.${p}` as Key);
</script>

<div class={card}>
	<div class="flex items-start gap-3">
		<span class="grid size-10 shrink-0 place-items-center rounded-lg bg-surface2 text-acct"><Sparkles class="size-5" aria-hidden="true" /></span>
		<div class="min-w-0">
			<h2 class="text-xl font-semibold">{t('ai.title')}</h2>
			<p class="mt-1 text-sm text-muted">{t('ai.lead')}</p>
		</div>
	</div>

	<div class="mt-5 flex gap-3 rounded-xl border border-inc/50 bg-incf/10 p-4">
		<ShieldCheck class="mt-0.5 size-5 shrink-0 text-inc" aria-hidden="true" />
		<div class="text-sm"><p class="font-semibold">{t('ai.local.title')}</p><p class="mt-1">{t('ai.local.body')}</p></div>
	</div>

	{#if !llm}
		<Loader class="mt-5" label={t('common.loading')} />
	{:else}
		<form onsubmit={(e) => bz.run('save', () => save(e))}>
			<fieldset class="mt-5">
				<legend class="mb-1.5 text-sm font-semibold">{t('ai.provider')}</legend>
				<div class="grid gap-2 md:grid-cols-3">
					{#each PROVIDERS as p (p)}
						{@const [name, desc] = label(p)}
						<label class="flex min-h-14 cursor-pointer items-start gap-3 rounded-xl border p-3 has-[:checked]:border-acc has-[:checked]:bg-surface2 has-[:checked]:ring-1 has-[:checked]:ring-acc has-[:focus-visible]:ring-2 {choice === p ? '' : 'border-line'}">
							<input type="radio" name="provider" value={p} class="mt-1 size-5 shrink-0 accent-[var(--acc)]" bind:group={choice} onchange={() => ((tested = null), (saved = false), (model = choice === llm?.provider ? (llm.model ?? '') : ''))} />
							<span class="min-w-0"><span class="block text-[15px] font-semibold">{t(name)}</span><span class="block text-xs text-muted">{t(desc)}</span></span>
						</label>
					{/each}
				</div>
			</fieldset>

			<div class="mt-5 space-y-4">
				{#if choice === 'compatible'}
					<div class="rounded-xl bg-surface2 p-4 text-sm" data-testid="ai-endpoint">
						{#if llm.endpoint_configured}
							<p class="flex items-center gap-2 font-semibold"><CircleCheck class="size-5 text-inc" aria-hidden="true" />{t('ai.endpoint.configured')}</p>
							<p class="mt-1 text-muted">{t('ai.endpoint.configured_d', { model: llm.endpoint_model ?? '' })}</p>
						{:else}
							<p class="flex items-center gap-2 font-semibold"><Info class="size-5 text-muted" aria-hidden="true" />{t('ai.endpoint.none')}</p>
							<p class="mt-1 text-muted">{t('ai.endpoint.none_d')}</p>
						{/if}
						{#if me.is_admin}<a href="/settings?tab=admin" class="mt-1 inline-flex min-h-11 items-center font-semibold text-acct">{t('ai.endpoint.admin_link')}</a>{/if}
					</div>
				{:else}
					<div>
						<label for="ai-key" class="mb-1.5 block text-sm font-semibold">{t('ai.key')}</label>
						<div class="relative">
							<Lock class="absolute left-3 top-1/2 size-4 -translate-y-1/2 text-muted" aria-hidden="true" />
							<!-- new-password on purpose: with "off" Chrome still autofills the saved login password here. -->
							<input id="ai-key" type="password" autocomplete="new-password" placeholder={llm.set ? '••••••••••••••••' : choice === 'anthropic' ? 'sk-ant-…' : 'sk-…'} class="{field} num pl-9" bind:value={key} oninput={() => (saved = false)} />
						</div>
						<p class="mt-1.5 text-xs text-muted">
							{#if llm.set && llm.provider === choice}<span data-testid="ai-key-saved" class="font-medium text-inc">{t('ai.key_saved', { date: llm.updated_at ?? '' })}</span> · {t('ai.key_replace')}{:else}{t('ai.key_hint')}{/if}
						</p>
					</div>
					<div>
						<label for="ai-model" class="mb-1.5 block text-sm font-semibold">{t('ai.model')}</label>
						<input id="ai-model" class="{field} num" autocomplete="off" maxlength="100" bind:value={model} oninput={() => (saved = false)} />
						<p class="mt-1.5 text-xs text-muted">{t('ai.model_hint')}</p>
					</div>
				{/if}
			</div>

			<div class="mt-4 flex flex-col gap-3 sm:flex-row sm:items-center">
				<button type="button" class="{btn} border border-line" disabled={busy || (dirty ? !valid : !llm.active)} aria-busy={bz.is('test')} onclick={() => bz.run('test', test)}><Busy busy={bz.is('test')} label={t('common.testing')}><RotateCcw class="size-4" aria-hidden="true" />{t('ai.test')}</Busy></button>
				<div class="min-w-0 text-sm">
					{#if bz.is('test')}
						<Loader label={t('common.testing')} sub={t('common.minute')} />
					{:else if tested?.ok}
						<p role="status" class="flex items-center gap-2 font-semibold text-inc"><CircleCheck class="size-5 shrink-0" aria-hidden="true" />{t('ai.test_ok')}</p>
					{:else if tested}
						<p role="alert" class="flex items-start gap-2 font-semibold text-exp"><CircleAlert class="mt-0.5 size-5 shrink-0" aria-hidden="true" />{t('ai.test_fail', { why: errorText(tested.code ?? 'llm_unavailable') })}</p>
					{:else}<p class="text-muted">{t('ai.test_hint')}</p>{/if}
				</div>
			</div>
			{#if error}<p role="alert" class="mt-3 text-exp">{error}</p>{/if}
			<p class="mt-3 text-sm text-muted" data-testid="ai-active">{llm.active ? t('ai.active', { who: who(llm.active) }) : t('ai.active_none')}</p>

			<div class="mt-6 flex flex-col-reverse gap-2 border-t border-line/60 pt-5 sm:flex-row sm:items-center sm:justify-between">
				{#if llm.set}<button type="button" class="{btn} border border-line text-exp" disabled={busy} aria-busy={bz.is('del')} onclick={() => bz.run('del', removeKey)}><Busy busy={bz.is('del')} label={t('common.working')}><Trash2 class="size-4" aria-hidden="true" />{t('ai.delete_key')}</Busy></button>{:else}<span></span>{/if}
				<div class="flex flex-col gap-2 sm:flex-row sm:items-center">
					{#if saved}<p role="status" class="flex items-center gap-1.5 text-sm font-semibold text-inc"><Check class="size-4" aria-hidden="true" />{t('ai.saved')}</p>{/if}
					<button class="{btn} bg-acc text-white" disabled={busy || !dirty || !valid} aria-busy={bz.is('save')}><Busy busy={bz.is('save')} label={t('common.saving')}><Check class="size-4" aria-hidden="true" />{t('ai.save')}</Busy></button>
				</div>
			</div>
		</form>
	{/if}
</div>

{#if llm}
	<form class="{card} mt-4" onsubmit={(e) => bz.run('names', () => saveNames(e))}>
		<label for="ai-names" class="block text-sm font-semibold">{t('ai.holder.title')}</label>
		<input id="ai-names" class="{field} mt-1.5" autocomplete="off" maxlength="300" bind:value={names} oninput={() => (namesSaved = false)} />
		<p class="mt-1.5 text-xs text-muted">{t('ai.holder.hint')}</p>
		<div class="mt-3 flex items-center gap-3">
			<button class="{btn} border border-line" disabled={busy || names.trim() === llm.holder_names} aria-busy={bz.is('names')}><Busy busy={bz.is('names')} label={t('common.saving')}>{t('ai.holder.save')}</Busy></button>
			{#if namesSaved}<p role="status" class="flex items-center gap-1.5 text-sm font-semibold text-inc"><Check class="size-4" aria-hidden="true" />{t('ai.saved')}</p>{/if}
		</div>
	</form>
{/if}

<div class="mt-4 flex gap-3 rounded-xl bg-surface2 p-4 text-sm">
	<Info class="mt-0.5 size-5 shrink-0 text-muted" aria-hidden="true" />
	<div><p class="font-semibold">{t('ai.sub.title')}</p><p class="mt-1 text-muted">{t('ai.sub.body')}</p></div>
</div>
