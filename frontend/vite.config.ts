import tailwindcss from '@tailwindcss/vite';
import adapter from '@sveltejs/adapter-static';
import { sveltekit } from '@sveltejs/kit/vite';
import { defineConfig } from 'vite';

export default defineConfig({
	plugins: [
		tailwindcss(),
		sveltekit({
			compilerOptions: {
				// Force runes mode for the project, except for libraries. Can be removed in svelte 6.
				runes: ({ filename }) =>
					filename.split(/[/\\]/).includes('node_modules') ? undefined : true
			},
			adapter: adapter({ fallback: 'index.html' }),
			// Absolute asset URLs: the SPA fallback serves index.html at nested paths.
			paths: { relative: false }
		})
	],
	// Keep the browser's Host: the backend's same-origin check compares it with Origin (the string form sets changeOrigin).
	server: { proxy: { '/api': { target: 'http://127.0.0.1:8088', changeOrigin: false } } }
});
