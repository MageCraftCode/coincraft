import type { Schemas } from './api';
import { t } from './i18n.svelte';
import { difference } from './money';

type Entry = Schemas['EntryOut'];
export type DayGroup = { date: string; label: string; total: string; items: Entry[] };

const neg = (e: Entry) => e.amount.startsWith('-');

/** What the Gastos / Ingresos list shows: its own kind plus the outgoing (Gastos) or incoming (Ingresos) transfer leg; split parents give way to their parts. */
export function listed(entries: Entry[], kind: 'expense' | 'income' | 'all'): Entry[] {
	return entries.filter((e) => !e.is_split_parent && (kind === 'all' || e.kind === kind || (e.kind === 'transfer' && neg(e) === (kind === 'expense'))));
}

/** "jue 12/11": weekday plus dd/MM of a local date, for chart labels. */
export function dayShort(date: string, lang: string): string {
	const weekday = new Intl.DateTimeFormat(lang === 'es' ? 'es-CR' : 'en-US', { timeZone: 'UTC', weekday: 'short' }).format(new Date(`${date}T00:00:00Z`));
	return `${weekday.replace('.', '')} ${date.slice(8)}/${date.slice(5, 7)}`;
}

/** "lun 12 oct", or "Hoy · mié 14 oct" / "Ayer · …" relative to `today` (the viewer's local date). */
export function dayLabel(date: string, today: string, lang: string): string {
	const p = Object.fromEntries(
		new Intl.DateTimeFormat(lang === 'es' ? 'es-CR' : 'en-US', { timeZone: 'UTC', weekday: 'short', day: 'numeric', month: 'short' }).formatToParts(new Date(`${date}T00:00:00Z`)).map((x) => [x.type, x.value])
	);
	const text = `${p.weekday} ${p.day} ${p.month}`;
	const ago = (Date.parse(`${today}T00:00:00Z`) - Date.parse(`${date}T00:00:00Z`)) / 864e5;
	return ago === 0 ? `${t('lists.today')} · ${text}` : ago === 1 ? `${t('lists.yesterday')} · ${text}` : text;
}

/** Newest day first; in a day the entries with a known time first (latest first), then the date-only ones. Totals come from the summary. */
export function groupByDay(entries: Entry[], days: Schemas['DayOut'][], kind: 'expense' | 'income' | 'all', today: string, lang: string): DayGroup[] {
	const byDay = Map.groupBy(entries, (e) => e.occurred_local.slice(0, 10));
	const byTotal = new Map(days.map((d) => [d.date, d]));
	return [...byDay.keys()]
		.sort()
		.reverse()
		.map((date) => {
			const d = byTotal.get(date);
			const expenses = difference(d?.expenses ?? '0', [d?.planned_expenses ?? '0']);
			const incomes = difference(d?.incomes ?? '0', [d?.planned_incomes ?? '0']);
			return {
				date,
				label: dayLabel(date, today, lang),
				total: kind === 'all' ? difference(incomes, [expenses]) : kind === 'expense' ? expenses : incomes,
				items: byDay.get(date)!.toSorted((a, b) => Number(b.time_known) - Number(a.time_known) || Date.parse(b.occurred_at) - Date.parse(a.occurred_at))
			};
		});
}

// "cafe" must find "Café": compare without accents or case.
const plain = (s: string) => s.normalize('NFD').replace(/\p{M}/gu, '').toLowerCase();

/** True when `q` is empty or any of `values` contains it (accent- and case-insensitive). */
export function matchesAny(q: string, values: (string | null | undefined)[]): boolean {
	const needle = plain(q.trim());
	return !needle || values.some((v) => v && plain(v).includes(needle));
}

export const matches = (e: Entry, q: string): boolean => matchesAny(q, [e.category?.name, e.category?.original, e.description, e.amount, ...e.tags.map((x) => x.name)]);

/** `part` as tenths of a percent of `total` (decimal strings, sign ignored), exact BigInt: no float ever touches an amount. */
export function permille(part: string, total: string): number {
	const units = (s: string) => {
		const [i, f = ''] = s.replace('-', '').split('.');
		return BigInt(i + f.padEnd(4, '0').slice(0, 4));
	};
	const whole = units(total);
	return whole === 0n ? 0 : Number((units(part) * 1000n) / whole);
}
