// Runs before first paint (blocking, from app.html) so a light user never sees the dark default.
try {
	if (localStorage.getItem('pw.theme') === 'light') document.documentElement.classList.remove('dark');
} catch {
	// blocked storage: stay on the dark default
}
