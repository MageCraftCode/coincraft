// No red or green (they mean expense/income in the app). Ten colors from the dataviz families (violet, blue, orange, amber, magenta, teal) plus lightness variants (sky, navy, brown, lilac), so any two differ by OKLab dE >= 15 (x100); [0] violet is also the budgets accent.
export const fallbackColors = ['#7c3aed', '#2f86e8', '#86d3f2', '#2f45b0', '#ea6a2a', '#f2c230', '#8a5a1f', '#d946a8', '#0b8a8a', '#e8a6e4'];
// Slices next to each other must differ by at least this much (palette-wide minimum is 15).
export const neighbourDeltaE = 28;
const neutral = '#64748b';

export const categoryColor = (color: string | null | undefined) => color && /^#[0-9a-f]{6}$/i.test(color) ? color : neutral;

const hash = (id: string) => [...id].reduce((h, c) => (h * 31 + c.charCodeAt(0)) >>> 0, 0);
export const hue = (hex: string) => {
	const [r, g, b] = [1, 3, 5].map((i) => parseInt(hex.slice(i, i + 2), 16) / 255);
	const max = Math.max(r, g, b), d = max - Math.min(r, g, b);
	return d === 0 ? 0 : ((max === r ? ((g - b) / d) % 6 : max === g ? (b - r) / d + 2 : (r - g) / d + 4) * 60 + 360) % 360;
};
const linear = (c: number) => (c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4);
const oklab = (hex: string) => {
	const [r, g, b] = [1, 3, 5].map((i) => linear(parseInt(hex.slice(i, i + 2), 16) / 255));
	const l = Math.cbrt(0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b), m = Math.cbrt(0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b), q = Math.cbrt(0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b);
	return [0.2104542553 * l + 0.793617785 * m - 0.0040720468 * q, 1.9779984951 * l - 2.428592205 * m + 0.4505937099 * q, 0.0259040371 * l + 0.7827717662 * m - 0.808675766 * q];
};
export const deltaE = (a: string, b: string) => { const x = oklab(a), y = oklab(b); return 100 * Math.hypot(x[0] - y[0], x[1] - y[1], x[2] - y[2]); };
const near = (a: string, b: string) => deltaE(a, b) < neighbourDeltaE;

// Colors of one chart's slices, in display order. Charts ignore a category's own stored color. Each slice takes its id-hashed palette color, else the next palette entry, so that within the chart no color repeats (until the palette runs out) and no slice is close in color to its neighbours, last included (donut wrap). Backtracking search; same ids, same colors. No id = "Sin categoría" = neutral grey, outside the palette.
export const sliceColors = (slices: { id?: string | null }[]) => {
	const n = fallbackColors.length;
	const out: (string | null)[] = [];
	const used = new Map<string, number>();
	const fits = (c: string, k: number) => {
		if ((used.get(c) ?? 0) > Math.floor(out.slice(0, k).filter(Boolean).length / n)) return false;
		const prev = out[k - 1];
		if (prev && near(prev, c)) return false;
		const first = out[0];
		return !(k === slices.length - 1 && first && near(first, c));
	};
	let budget = 20000; // shortcut: unsatisfiable inputs give up after this many tries and fall back to the plain hash color
	const place = (k: number): boolean => {
		if (k === slices.length) return true;
		const id = slices[k].id;
		if (!id) { out[k] = null; return place(k + 1); }
		const h = hash(id) % n;
		for (let i = 0; i < n && budget-- > 0; i++) {
			const c = fallbackColors[(h + i) % n];
			if (!fits(c, k)) continue;
			out[k] = c;
			used.set(c, (used.get(c) ?? 0) + 1);
			if (place(k + 1)) return true;
			used.set(c, used.get(c)! - 1);
		}
		return false;
	};
	if (!place(0)) return slices.map((s) => (s.id ? fallbackColors[hash(s.id) % n] : neutral));
	return out.map((c) => c ?? neutral);
};
