export type Choice = 'none' | 'at' | 'day_before' | 'custom';

export function shortcutValue(choice: 'at' | 'day_before', occurredLocal: string): string {
	if (choice === 'at') return occurredLocal;
	const date = new Date(`${occurredLocal.slice(0, 10)}T00:00:00Z`);
	date.setUTCDate(date.getUTCDate() - 1);
	return `${date.toISOString().slice(0, 10)}T${occurredLocal.slice(11, 16)}`;
}

export function isFuture(local: string, nowLocal: string): boolean {
	return local > nowLocal;
}

export function isValidLocal(local: string): boolean {
	const match = /^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2})$/.exec(local);
	if (!match) return false;
	const [, year, month, day, hour, minute] = match.map(Number);
	if (month < 1 || month > 12 || hour > 23 || minute > 59) return false;
	const days = month === 2 ? ((year % 4 === 0 && year % 100 !== 0) || year % 400 === 0 ? 29 : 28) : [4, 6, 9, 11].includes(month) ? 30 : 31;
	return day >= 1 && day <= days;
}

export function localLabel(local: string): string {
	return `${local.slice(8, 10)}/${local.slice(5, 7)}/${local.slice(2, 4)} ${local.slice(11, 16)}`;
}
