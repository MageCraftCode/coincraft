import { defineConfig, devices } from '@playwright/test';

const POLICY = '**/policy.e2e.ts';
const PWA_TESTS = ['**/pwa.e2e.ts', '**/offline-*.e2e.ts'];
const webkitBaseURL = (globalThis as typeof globalThis & { process?: { env?: Record<string, string | undefined> } }).process?.env?.COINCRAFT_E2E_WEBKIT_BASE_URL;
if (webkitBaseURL && new URL(webkitBaseURL).protocol !== 'https:') {
	throw new Error('COINCRAFT_E2E_WEBKIT_BASE_URL must use HTTPS because the session cookie is Secure.');
}
const policyDependencies = ['mobile', 'desktop', 'firefox-pwa', ...(webkitBaseURL ? ['webkit-pwa'] : [])];

// e2e runs against the real axum binary serving the built SPA (same shape as production).
export default defineConfig({
	testMatch: '**/*.e2e.ts',
	globalSetup: './e2e/global-setup.ts',
	// en-US: the English assertions rely on it (coincraft-cli admins default to `en`).
	// Blocked: page.route() misses requests of a page the service worker controls (account_sharing flaked on that timing); pwa.e2e.ts re-allows it.
	use: { baseURL: 'http://localhost:8088', locale: 'en-US', serviceWorkers: 'block' },
	projects: [
		{ name: 'mobile', testIgnore: POLICY, use: { ...devices['Pixel 7'], viewport: { width: 390, height: 844 } } },
		{ name: 'desktop', testIgnore: POLICY, use: { ...devices['Desktop Chrome'], viewport: { width: 1440, height: 900 } } },
		{ name: 'firefox-pwa', testMatch: PWA_TESTS, use: { browserName: 'firefox', viewport: { width: 1440, height: 900 } } },
		...(webkitBaseURL
			? [{ name: 'webkit-pwa', testMatch: PWA_TESTS, use: { browserName: 'webkit' as const, baseURL: webkitBaseURL, viewport: { width: 390, height: 844 } } }]
			: []),
		// The require-2FA policy is instance-wide: while it is on, every user without 2FA is locked out of the app, so
		// its spec runs alone, after everything else, one viewport at a time.
		{ name: 'policy-mobile', testMatch: POLICY, dependencies: policyDependencies, use: { ...devices['Pixel 7'], viewport: { width: 390, height: 844 } } },
		{ name: 'policy-desktop', testMatch: POLICY, dependencies: ['policy-mobile'], use: { ...devices['Desktop Chrome'], viewport: { width: 1440, height: 900 } } }
	],
	webServer: [
		{
			command: 'node e2e/mock-source.mjs',
			port: 18099,
			reuseExistingServer: false
		},
		{
			// Fake OpenAI-compatible endpoint for the Asistente IA e2e (canned patterns, no real model).
			command: 'node e2e/mock-llm.mjs',
			port: 18098,
			reuseExistingServer: false
		},
		{
			command: 'pnpm build && cd ../backend && cargo run -q --features e2e-fake-mail',
			// The EUR source is unreachable on purpose: the real Hacienda rate (today's date) would outrank the manual 2026-10-18 EUR row the admin e2e checks.
			// The import source is the local mock; private addresses are allowed only here. The bank mailbox is a fake built from committed
			// fixtures: it exists only in a binary built with the `e2e-fake-mail` cargo feature (see bank_import/importer.rs).
			env: { COINCRAFT_ATTACHMENT_DIR: '../.data/e2e-attachments', PUBLIC_URL: 'http://localhost:8088', COINCRAFT_IMPORT_URL: 'http://127.0.0.1:18099', COINCRAFT_FX_ALLOW_PRIVATE: '1', COINCRAFT_FX_HACIENDA_URL: 'http://127.0.0.1:1/euro', COINCRAFT_NOTIFY_TICK_SECS: '2', COINCRAFT_FAKE_MAIL_DIR: '../backend/crates/bank_mail/tests/fixtures' },
			url: 'http://localhost:8088/api/health',
			timeout: 300_000,
			reuseExistingServer: false
		}
	]
});
