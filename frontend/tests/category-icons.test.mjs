import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import test from 'node:test';

const read = (p) => readFile(new URL(p, import.meta.url), 'utf8');
const [backend, icons, texts] = await Promise.all([read('../../backend/crates/api/src/routes/categories.rs'), read('../src/lib/categoryIcons.ts'), read('../src/lib/i18n.icons.ts')]);
const sorted = (a) => [...a].sort();
const quoted = (s) => [...s.matchAll(/"([a-z0-9-]+)"/g)].map((m) => m[1]);

const backendNames = quoted(backend.match(/const ICONS: &\[&str\] = &\[([^\]]*)\]/)[1]);
const table = icons.match(/CATEGORY_ICONS: Record<string, Component> = \{([^}]*)\}/)[1];
const tableNames = [...table.matchAll(/(?:^|[,\s])'?([a-z0-9-]+)'?: ([A-Z][A-Za-z0-9]*)/g)].map((m) => m[1]);
const imported = icons.match(/import \{([^}]*)\} from '@lucide\/svelte'/)[1].split(',').map((s) => s.trim());
const grouped = [...icons.match(/ICON_GROUPS = \[([\s\S]*?)\] as const/)[1].matchAll(/'([a-z0-9-]+)'/g)].map((m) => m[1]).filter((n) => !/^(food|home|transport|health|leisure|finance|work|education|family|pets|gifts|travel)$/.test(n));

test('backend allowlist equals the frontend one', () => {
	assert.equal(backendNames.length, 148);
	assert.deepEqual(sorted(tableNames), sorted(backendNames));
});

test('every icon is imported, grouped once and named in English and Spanish', () => {
	for (const m of table.matchAll(/: ([A-Z][A-Za-z0-9]*)/g)) assert.ok(imported.includes(m[1]), `${m[1]} is not imported`);
	assert.deepEqual(sorted(grouped), sorted(backendNames));
	const en = texts.slice(0, texts.indexOf('export const iconsEs'));
	const es = texts.slice(texts.indexOf('export const iconsEs'));
	for (const [lang, src] of [['en', en], ['es', es]]) {
		for (const n of backendNames) {
			assert.match(src, new RegExp(`'icon\\.l\\.${n}': '[^']+'`), `${lang} label of ${n}`);
			assert.match(src, new RegExp(`'icon\\.k\\.${n}': '[^']+'`), `${lang} search words of ${n}`);
		}
	}
});
