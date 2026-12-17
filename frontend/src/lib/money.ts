import type { Lang } from './i18n.svelte';

export function formatMoney(amount: string, currency: string, lang: Lang, digits = 2): string {
	// ECMA-402 NumberFormat accepts decimal strings directly, preserving their exact input.
	return new Intl.NumberFormat(lang === 'es' ? 'es-CR' : 'en-US', {
		style: 'currency',
		currencyDisplay: 'narrowSymbol',
		currency,
		minimumFractionDigits: digits,
		maximumFractionDigits: digits
	}).format(amount as unknown as number);
}

/** Display an amount without its sign (kind is shown by colour); string-only, never a Number. */
export const unsigned = (amount: string): string => (amount.startsWith('-') ? amount.slice(1) : amount);

/** Keypad text ("12,5", "0012") to "<int>.<dp decimals>"; null when it is not an amount (",", "1,234", ""). */
export function parseKeypad(input: string, decimals = 2): string | null {
	const m = new RegExp(`^(\\d+)(?:[.,](\\d{0,${decimals}}))?$`).exec(input);
	return m ? `${m[1].replace(/^0+(?=\d)/, '')}.${(m[2] ?? '').padEnd(decimals, '0')}` : null;
}

/** A decimal string grouped for an input ("2000.00" → "2 000,00" in es-CR), from the string itself (no Number). */
export const groupAmount = (amount: string, lang: Lang): string =>
	new Intl.NumberFormat(lang === 'es' ? 'es-CR' : 'en-US', { minimumFractionDigits: 2, maximumFractionDigits: 2 }).format(amount as unknown as number);

/** Input text as typed or grouped by `groupAmount` back to "<int>.<2 dp>"; null when it is not an amount. */
export const parseGrouped = (input: string, lang: Lang): string | null => parseKeypad(input.trim().replace(lang === 'es' ? /\s/g : /,/g, ''));

/** Decimal string (up to 4 dp, optional "-") as BigInt units of 1/10000: JS floats must never touch money. */
export function units(s: string): bigint {
	const neg = s.startsWith('-');
	const [i, f = ''] = (neg ? s.slice(1) : s).split('.');
	const u = BigInt(i + f.padEnd(4, '0').slice(0, 4));
	return neg ? -u : u;
}

/** Units back to "<signed int>.<4 dp>". */
export function fromUnits(d: bigint): string {
	const abs = d < 0n ? -d : d;
	return `${d < 0n ? '-' : ''}${abs / 10000n}.${String(abs % 10000n).padStart(4, '0')}`;
}

/** `total` minus the sum of `parts` (decimal strings, up to 4 dp), exact. Returns "<signed int>.<4 dp>". */
export const difference = (total: string, parts: string[]): string => fromUnits(units(total) - parts.reduce((sum, p) => sum + units(p), 0n));

// Empty until the accounts have loaded (Intl rejects an empty code).
export const currencySymbol = (currency: string): string =>
	!currency ? '' : new Intl.NumberFormat('en-US', { style: 'currency', currencyDisplay: 'narrowSymbol', currency }).formatToParts(0).find((p) => p.type === 'currency')?.value ?? currency;

/** Keypad buffer split for display: grouped integer part and decimals, from the string alone (no Number). */
export function keypadParts(text: string, lang: Lang): { int: string; sep: string; dec: string } {
	const parts = new Intl.NumberFormat(lang === 'es' ? 'es-CR' : 'en-US').formatToParts(1234567.5);
	const group = parts.find((p) => p.type === 'group')?.value ?? ',';
	const sep = parts.find((p) => p.type === 'decimal')?.value ?? '.';
	const m = /^(\d*)(?:([.,])(\d*))?$/.exec(text);
	if (!m) return { int: text, sep: '', dec: '' };
	const int = (m[1].replace(/^0+(?=\d)/, '') || '0').replace(/\B(?=(\d{3})+$)/g, group);
	// Decimals show as typed; before any separator the usual ",00" is a muted hint.
	return { int, sep, dec: m[2] ? m[3] : '00' };
}

/** `charged / original` to `decimals` places (3 by default, half up) from decimal strings, BigInt only; null when either is not positive. */
export function rate(charged: string, original: string, decimals = 3): string | null {
	const c = units(charged), o = units(original);
	if (c <= 0n || o <= 0n) return null;
	const scale = 10n ** BigInt(decimals);
	const r = (c * 2n * scale + o) / (2n * o);
	return `${r / scale}.${String(r % scale).padStart(decimals, '0')}`;
}
