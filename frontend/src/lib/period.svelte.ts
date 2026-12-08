import { client } from './api';
import { orderSaver } from './orderSaver';
import { localInputNow } from './date';
import { me } from './me.svelte';
import * as math from './periodMath';
import type { Lang } from './i18n.svelte';

const KEY = 'pw.period';
type Stored = { month: string | null; from: string | null; to: string | null; includePlanned: boolean };

export const MAX_DAYS = 400; // the API's limit for a range

const DATE = /^\d{4}-\d{2}-\d{2}$/;
const validDate = (v: unknown): v is string => typeof v === 'string' && DATE.test(v) && new Date(`${v}T00:00:00Z`).toISOString().slice(0, 10) === v;
const spanDays = (from: string, to: string) => (Date.parse(`${to}T00:00:00Z`) - Date.parse(`${from}T00:00:00Z`)) / 864e5;

/** Why a range (end inclusive) cannot be requested, or null. */
export function rangeError(from: string, until: string): 'order' | 'long' | null {
	if (from > until) return 'order';
	return spanDays(from, until) + 1 > MAX_DAYS ? 'long' : null;
}

/** Storage can be blocked or full: the period then just lives in memory. */
function store(value: string): void {
	try {
		localStorage.setItem(KEY, value);
	} catch {
		// ignored on purpose
	}
}

// Stored values are untrusted (old versions, hand edits): drop whatever part is invalid so a bad value cannot wedge every page.
function read(): Stored {
	let raw: string | null = null;
	try {
		raw = localStorage.getItem(KEY);
	} catch {
		// blocked storage: keep the period in memory only
	}
	let s: Record<string, unknown> = {};
	try {
		const parsed = JSON.parse(raw ?? 'null');
		if (parsed && typeof parsed === 'object') s = parsed;
	} catch {
		// unreadable storage: start from the default month
	}
	const month = typeof s.month === 'string' && /^\d{4}-(0[1-9]|1[0-2])$/.test(s.month) ? s.month : null;
	const range = !month && validDate(s.from) && validDate(s.to) && s.from < s.to && spanDays(s.from, s.to) <= MAX_DAYS;
	const out: Stored = {
		month,
		from: range ? (s.from as string) : null,
		to: range ? (s.to as string) : null,
		includePlanned: s.includePlanned !== false
	};
	if (raw !== null && raw !== JSON.stringify(out)) store(JSON.stringify(out));
	return out;
}

/**
 * The viewed range (kept in localStorage) and the accounts switched off, which live on the server
 * (`me.hidden_accounts`) so every device and the MCP agent see the same set. Until /me
 * has answered, queries omit `exclude` and the server applies the stored set itself. `synced` is
 * deliberately not reactive: flipping it must not refetch what the server already answered.
 */
export const period: Stored & { excluded: string[]; excludedFailed: boolean } = $state({ ...read(), excluded: [], excludedFailed: false });
let synced = false;
// Bumped when the set changes after a load may have gone out without `exclude`: `synced` is not reactive, so
// such a load would otherwise never learn of the change. Not bumped by the first /me answer (it equals what that load got).
const exclusion = $state({ version: 0 });
let confirmed: string[] = []; // the set the server is known to hold: where a refused toggle goes back to
let earlyListed: string[] | null = null;
const save = () => store(JSON.stringify({ month: period.month, from: period.from, to: period.to, includePlanned: period.includePlanned }));
const day = (iso: string, delta = 0) => new Date(Date.parse(`${iso}T00:00:00Z`) + delta * 864e5);

const isoDay = (d: Date) => d.toISOString().slice(0, 10);

// Financial months: a period starts on `startDay` (1..=28) and is named `YYYY-MM` after the month it starts in (see periodMath.ts).
export const periodStart = (label: string, startDay = me.monthStartDay) => math.periodStart(label, startDay);
export const labelOf = (date: string, startDay = me.monthStartDay) => math.labelOf(date, startDay);
export const periodBounds = (label: string, startDay = me.monthStartDay) => math.periodBounds(label, startDay);

/** The period holding today in the user's timezone. */
export function currentLabel(timezone = me.timezone, startDay = me.monthStartDay): string {
	return labelOf(localInputNow(timezone).slice(0, 10), startDay);
}

/** Local dates `from` to `until` (exclusive), for charts that wrap a month end. */
export function datesBetween(from: string, until: string): string[] {
	const out: string[] = [];
	for (let d = day(from); isoDay(d) < until && out.length <= MAX_DAYS; d = new Date(d.getTime() + 864e5)) out.push(isoDay(d));
	return out;
}

/** First visit: the period holding today in the user's timezone. */
export function initPeriod(timezone: string, startDay = me.monthStartDay): void {
	if (period.month || period.from) return;
	period.month = currentLabel(timezone, startDay);
	save();
}

export function shiftMonth(n: number): void {
	if (!period.month) return;
	const [y, m] = period.month.split('-').map(Number);
	period.month = new Date(Date.UTC(y, m - 1 + n, 1)).toISOString().slice(0, 7);
	save();
}

export function setMonth(month: string): void {
	Object.assign(period, { month, from: null, to: null });
	save();
}

/** YYYY-MM-DD, `to` exclusive. */
export function setRange(from: string, to: string): void {
	Object.assign(period, { month: null, from, to });
	save();
}

/** A page asks the Shell on screen to open the accounts panel, where accounts are hidden or shown. */
export const panelRequest = $state({ n: 0 });

export function togglePlanned(): void {
	period.includePlanned = !period.includePlanned;
	save();
}

export const plannedQuery = () => ({ include_planned: period.includePlanned });

let edits = 0;
/** Taken before reading `GET /me`: its answer is stale if a save was pending then, or a toggle came after. */
export const excludedSnapshot = (): number => (saveExcluded.busy() ? -1 : edits);

/** The server's set, from `GET /me`. */
export function loadExcluded(ids: string[], asOf = excludedSnapshot()): void {
	if (asOf === edits) {
		if (ids.join() !== period.excluded.join()) {
			period.excluded = ids; // same set: no refetch
			if (synced) exclusion.version++; // changed on another device
		}
		confirmed = ids;
	} else exclusion.version++; // the user edited before /me answered: loads that went out without `exclude` must repeat with it
	synced = true;
	const l = earlyListed;
	earlyListed = null; // once: a later /me refresh must not prune with a stale account list
	if (l) pruneExcluded(l);
}

// Saves run one at a time in tap order, so a slow earlier PATCH can never land after a later one. Each PATCH sets
// the whole list, so it is safe to repeat: one retry rides out a transient 5xx.
const saveExcluded = orderSaver(
	async (ids) => {
		const send = () => client.PATCH('/me', { body: { hidden_accounts: ids } });
		await send().catch(send);
		confirmed = ids;
		period.excludedFailed = false;
	},
	async (isCurrent) => {
		if (isCurrent()) {
			period.excluded = confirmed;
			exclusion.version++;
		}
	},
	() => (period.excludedFailed = true)
);

/** Optimistic: the panel changes at once, and the set is put back if the server refuses it. */
export function setExcluded(ids: string[]): void {
	edits++;
	exclusion.version++;
	period.excluded = ids;
	period.excludedFailed = false;
	saveExcluded(ids);
}

/** Forget excluded ids that are no longer listed (archived or unshared accounts). */
export function pruneExcluded(listed: string[]): void {
	if (!synced) {
		earlyListed = listed; // the accounts can arrive before /me: prune once the set is known
		return;
	}
	const kept = period.excluded.filter((id) => listed.includes(id));
	if (kept.length !== period.excluded.length) setExcluded(kept);
}

export function toggleAccount(id: string): void {
	setExcluded(period.excluded.includes(id) ? period.excluded.filter((x) => x !== id) : [...period.excluded, id]);
}

/** `exclude` for a query; an explicit empty one overrides the server's stored set. */
export const excludeQuery = (): { exclude?: string } => {
	void exclusion.version; // a load that ran before /me answered still depends on later changes
	return synced ? { exclude: period.excluded.join(',') } : {};
};

/** Bounds of the viewed range as local dates, `to` exclusive. */
export function bounds(): { from: string; to: string } {
	if (period.month) return periodBounds(period.month);
	return { from: period.from!, to: period.to! };
}

export function rangeQuery() {
	const q = period.month ? { month: period.month } : { from: period.from!, to: period.to! };
	return { ...q, ...excludeQuery(), ...plannedQuery() };
}

const locale = (lang: Lang) => (lang === 'es' ? 'es-CR' : 'en-US');
function dayMonth(d: Date, lang: Lang): string {
	const p = Object.fromEntries(new Intl.DateTimeFormat(locale(lang), { timeZone: 'UTC', day: '2-digit', month: 'short' }).formatToParts(d).map((x) => [x.type, x.value]));
	return `${p.day} ${p.month}`;
}

/** "15 nov – 14 dic" for backend dates, `to` exclusive (the end shown inclusive). */
export function spanText(from: string, to: string, lang: Lang): string {
	return `${dayMonth(day(from), lang)} – ${dayMonth(day(to, -1), lang)}`;
}

/** The viewed range as "15 nov – 14 dic". */
export function rangeText(lang: Lang): string {
	const { from, to } = bounds();
	return spanText(from, to, lang);
}

/** "Octubre 2026" for a month, else the range text. */
export function rangeLabel(lang: Lang): string {
	if (!period.month) return rangeText(lang);
	const p = Object.fromEntries(new Intl.DateTimeFormat(locale(lang), { timeZone: 'UTC', month: 'long', year: 'numeric' }).formatToParts(day(`${period.month}-01`)).map((x) => [x.type, x.value]));
	return `${p.month[0].toUpperCase()}${p.month.slice(1)} ${p.year}`;
}

/** Short name of the month `delta` away from the viewed one ("sep"). */
export function neighbourMonth(delta: number, lang: Lang): string {
	const [y, m] = period.month!.split('-').map(Number);
	return new Intl.DateTimeFormat(locale(lang), { timeZone: 'UTC', month: 'short' }).format(new Date(Date.UTC(y, m - 1 + delta, 1)));
}

/** "01/10/26 – 31/10/26" (the end shown inclusive). */
export function rangeNumeric(): string {
	const { from, to } = bounds();
	const f = (d: Date) => `${d.toISOString().slice(8, 10)}/${d.toISOString().slice(5, 7)}/${d.toISOString().slice(2, 4)}`;
	return `${f(day(from))} – ${f(day(to, -1))}`;
}
