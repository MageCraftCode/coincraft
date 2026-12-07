import type { Lang } from '../i18n.svelte.ts';

const locale = (language: Lang) => (language === 'es' ? 'es-CR' : 'en-US');
const isoDate = (date: string) => `${date.slice(8, 10)}/${date.slice(5, 7)}/${date.slice(2, 4)}`;

export function offlineDateRange(from: string, to: string): string {
	const end = new Date(Date.parse(`${to}T00:00:00Z`) - 86_400_000).toISOString().slice(0, 10);
	return `${isoDate(from)} – ${isoDate(end)}`;
}

export function offlineTimestamp(value: string, timezone: string, language: Lang): string {
	const parts = Object.fromEntries(
		new Intl.DateTimeFormat(locale(language), {
			timeZone: timezone,
			year: '2-digit',
			month: '2-digit',
			day: '2-digit',
			hour: '2-digit',
			minute: '2-digit',
			hourCycle: 'h23'
		})
			.formatToParts(new Date(value))
			.map(({ type, value: part }) => [type, part])
	);
	return `${parts.day}/${parts.month}/${parts.year} ${parts.hour}:${parts.minute}`;
}

/** A planned income or expense: a rule preview, or dated after `now`. Judged at read time, not by the flag saved at download. */
export function isPlannedNow(entry: { kind: string; occurred_at: string; projection?: unknown }, now: number): boolean {
	return (entry.kind === 'expense' || entry.kind === 'income') && (Boolean(entry.projection) || Date.parse(entry.occurred_at) > now);
}
