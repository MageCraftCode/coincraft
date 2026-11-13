export function localInputNow(timeZone: string, now = new Date()): string {
	const parts = Object.fromEntries(
		new Intl.DateTimeFormat('en-US', {
			timeZone,
			year: 'numeric',
			month: '2-digit',
			day: '2-digit',
			hour: '2-digit',
			minute: '2-digit',
			hourCycle: 'h23'
		})
			.formatToParts(now)
			.map(({ type, value }) => [type, value])
	);
	return `${parts.year}-${parts.month}-${parts.day}T${parts.hour}:${parts.minute}`;
}

/** "2026-11-02" as "lun 02/11/26": weekday in the UI language, date always dd/MM/yy (never the browser's order). */
export function dateLabel(date: string, lang: string): string {
	if (!/^\d{4}-\d\d-\d\d$/.test(date)) return '';
	const day = new Intl.DateTimeFormat(lang === 'es' ? 'es-CR' : 'en-US', { weekday: 'short', timeZone: 'UTC' }).format(new Date(`${date}T00:00:00Z`));
	return `${day} ${date.slice(8)}/${date.slice(5, 7)}/${date.slice(2, 4)}`;
}
