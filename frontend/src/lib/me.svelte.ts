type Side = 'left' | 'right';
const KEY = 'pw.fab_side';
// Mirrored in localStorage so the + button is on its side at first paint, before GET /me answers.
const stored = (): Side => {
	try {
		return localStorage.getItem(KEY) === 'left' ? 'left' : 'right';
	} catch {
		return 'right';
	}
};

/** The signed-in user's profile, filled by the root layout from `GET /me`. */
export const me = $state({ id: '', email: '', display_name: '', loaded: false, timezone: 'America/Costa_Rica', monthStartDay: 1, fabSide: stored() });

export function setFabSide(side: string): void {
	me.fabSide = side === 'left' ? 'left' : 'right';
	try {
		localStorage.setItem(KEY, me.fabSide);
	} catch {
		// blocked or full storage only loses the no-flash hint
	}
}
