import { fromUnits, units } from './money.ts';

// Installment purchases: exact decimal-string helpers (BigInt units of 1/10000, never a JS number) for the preview and the
// early-payoff dialog. The server is the authority; these mirror its rounding so the preview shows what will be created.

/** cuota = round(total / n, 2) half-even, the last one absorbs the difference (same as the backend); null when either is below 0.01. */
export function splitCuotas(total: string, n: number): { cuota: string; last: string } | null {
	if (!/^\d+(\.\d{1,4})?$/.test(total) || !Number.isInteger(n) || n < 2 || n > 60) return null;
	const t = units(total);
	const den = BigInt(n) * 100n;
	let q = t / den;
	const twice = (t % den) * 2n;
	if (twice > den || (twice === den && q % 2n === 1n)) q += 1n;
	const cuota = q * 100n;
	const last = t - BigInt(n - 1) * cuota;
	return cuota < 100n || last < 100n ? null : { cuota: fromUnits(cuota), last: fromUnits(last) };
}

/** `first` ("YYYY-MM-DD") plus `months`, the day clamped to the month end (31 Jan + 1 = 28 Feb), counted from `first` like the server. */
export function addMonths(first: string, months: number): string {
	const [y, m, d] = first.split('-').map(Number);
	const total = y * 12 + (m - 1) + months;
	const year = Math.floor(total / 12);
	const month = total % 12;
	const day = Math.min(d, new Date(Date.UTC(year, month + 1, 0)).getUTCDate());
	return `${year}-${String(month + 1).padStart(2, '0')}-${String(day).padStart(2, '0')}`;
}

/** "2026-11-12" as "12/11/26". */
export const shortDate = (date: string): string => `${date.slice(8, 10)}/${date.slice(5, 7)}/${date.slice(2, 4)}`;

/** Sum of decimal strings (signs kept) as "<int>.<4 dp>". */
export const sumAmounts = (amounts: string[]): string => fromUnits(amounts.reduce((s, a) => s + units(a), 0n));
