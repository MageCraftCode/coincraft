export type Theme = 'dark' | 'light';

/** Signed-out pages and every new user start dark; `GET /me` supplies the saved choice. */
export function applyTheme(t: Theme): void {
	document.documentElement.classList.toggle('dark', t === 'dark');
	// app.html reads this before first paint so a light user gets no dark flash.
	try {
		localStorage.setItem('pw.theme', t);
	} catch {
		// blocked or full storage only loses the no-flash hint
	}
}
