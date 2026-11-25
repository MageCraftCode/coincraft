const norm = (s: string) => s.normalize('NFD').replace(/\p{M}/gu, '').toLowerCase().trim();
const grams = (s: string) => new Set(Array.from({ length: s.length - 2 }, (_, i) => s.slice(i, i + 3)));

/** Accent/case-insensitive match: substring under 3 chars, from 3 a substring or at least half the query trigrams in common (typo tolerant). */
export function ngramMatch(name: string, query: string): boolean {
	const n = norm(name),
		q = norm(query);
	if (!q || n.includes(q)) return true;
	if (q.length < 3) return false;
	const have = grams(n),
		want = [...grams(q)];
	return want.filter((g) => have.has(g)).length * 2 >= want.length;
}

export const sameName = (a: string, b: string) => norm(a) === norm(b);
