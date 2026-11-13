import { createRequire } from 'node:module';
import { mkdirSync, readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, resolve } from 'node:path';

const require = createRequire(new URL('../package.json', import.meta.url));
const { chromium } = require('@playwright/test');
const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const out = resolve(root, 'static/icons');
const svg = readFileSync(resolve(root, 'src/lib/assets/favicon.svg'), 'utf8');
const sizedSvg = svg.replace('<svg ', '<svg style="width:100%;height:100%;display:block" preserveAspectRatio="xMidYMid meet" ');
mkdirSync(out, { recursive: true });

const browser = await chromium.launch();
for (const [name, maskable] of [['icon-192', false], ['icon-512', false], ['icon-maskable-512', true]]) {
	const size = name === 'icon-192' ? 192 : 512;
	const page = await browser.newPage({ viewport: { width: size, height: size }, deviceScaleFactor: 1 });
	await page.setContent(`<body style="margin:0;width:100vw;height:100vh;display:grid;place-items:center;background:${maskable ? '#5b54f0' : 'transparent'}"><div style="min-width:0;min-height:0;width:100%;height:100%">${sizedSvg}</div></body>`);
	await page.screenshot({ path: resolve(out, `${name}.png`), omitBackground: !maskable });
	await page.close();
}
await browser.close();
