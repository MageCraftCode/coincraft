const zone = 'America/Costa_Rica';
const parts = (ms: number) => new Date(ms).toLocaleString('sv-SE', { timeZone: zone }).split(' ');

/** `YYYY-MM-DDTHH:mm` for `time` on `day` in Costa Rica; for today, a `time` still ahead is clamped to one minute ago (00:00 right after midnight), so the seed stays in today's page month and never in the future. */
export function crAtFrom(now: number, time: string, day?: string): string {
	const [today] = parts(now);
	const [before, hhmmBefore] = parts(now - 60_000);
	const limit = before === today ? hhmmBefore.slice(0, 5) : '00:00';
	return `${day ?? today}T${(day ?? today) === today && time > limit ? limit : time}`;
}
