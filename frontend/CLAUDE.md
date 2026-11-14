# frontend (SvelteKit SPA)

SvelteKit + Svelte 5 runes, TypeScript, Tailwind 4, adapter-static with `index.html`
fallback (`ssr = false`). axum serves the build; in dev vite proxies `/api` to :8088.

## Rules
- Mobile first. Every screen must work at 390 px and 1440 px (☰ drawer on phone, fixed sidebar on desktop).
- Talk to the backend only through the generated API client (from OpenAPI);
  no hand-written fetch shapes for API data.
- Money and dates are formatted by ONE helper each (es-CR locale; ₡ for CRC, $ for USD;
  dates `dd/MM/yy HH:mm` already formatted by the backend). Amounts arrive as strings —
  never parse them into JS `number` for arithmetic.
- All user-visible text goes through `#lib/i18n.svelte` (`t('key')`), English + Spanish;
  a key missing in one language is a type error. Default = browser language if supported,
  else English; after login the user's `language` wins.
- Icons from Lucide. No other app's artwork, icons or branding.
- Accessibility: real buttons/labels, keyboard reachable, Lighthouse a11y ≥ 90.

## e2e (`e2e/*.e2e.ts`, Playwright)
- Runs against the real axum binary serving the built SPA (`playwright.config.ts`), in two
  projects: `mobile` (390×844) and `desktop` (1440×900).
- Fixtures follow real (anonymized) import shapes, never invented ones.
- Prefer role/label locators; `data-testid` only where no accessible name exists.
