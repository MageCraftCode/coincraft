import { expect, test } from '@playwright/test';
import { makeUser, uniq } from './helpers';

// Widths around lg (sidebar and full header appear) and xl (the Show planned label appears).
const WIDTHS = [1024, 1040, 1100, 1279, 1280, 1300, 1440];
// The last page has no period controls.
const ROUTES = ['/entries', '/graphs/expenses', '/planning', '/locations', '/settings'];
// September is the longest month name in Spanish; the range is the longest period text.
const PERIODS = [{ month: '2026-09' }, { month: null, from: '2026-01-01', to: '2026-09-30' }];

for (const lang of ['en', 'es'] as const) {
	test(`header_fits_the_page_${lang}`, async ({ page }, info) => {
		test.skip(info.project.name !== 'desktop');
		await makeUser(page, uniq(`e2e-header-${lang}@example.test`), lang);
		await page.goto('/entries'); // storage needs a real origin
		const failures: string[] = [];
		for (const period of PERIODS) {
			await page.evaluate((p) => localStorage.setItem('pw.period', JSON.stringify({ ...p, includePlanned: true })), period);
			for (const route of ROUTES) {
				for (const width of WIDTHS) {
					await page.setViewportSize({ width, height: 900 });
					await page.goto(route);
					await expect(page.getByRole('button', { name: /^(Show planned|Mostrar planificados)$/ })).toBeVisible();
					// The title is only allowed to shorten where the header cannot hold it: around 1024 to 1040 px.
					const cut = await page.evaluate(() => { const h = document.querySelector('header h1')!; return h.scrollWidth - h.clientWidth; });
					if (cut > 0 && width >= 1100) failures.push(`${route} ${JSON.stringify(period)} ${width}px: title cut by ${cut}`);
					const [scroll, header] = await page.evaluate(() => [document.documentElement.scrollWidth - document.documentElement.clientWidth, document.querySelector('header')!.scrollWidth - document.querySelector('header')!.clientWidth]);
					if (scroll > 0 || header > 0) failures.push(`${route} ${JSON.stringify(period)} ${width}px: page +${scroll}, header +${header}`);
				}
			}
		}
		expect(failures).toEqual([]);
		// The shot shows the Spanish header at the two widths the review asked about.
		if (process.env.AMOUNT_SHOTS && lang === 'es') {
			await page.evaluate(() => localStorage.setItem('pw.period', JSON.stringify({ month: '2026-09', includePlanned: true })));
			for (const width of [1024, 1100, 1280]) {
				await page.setViewportSize({ width, height: 900 });
				await page.goto('/entries');
				await expect(page.getByRole('button', { name: 'Mostrar planificados' })).toBeVisible();
				await page.locator('header').screenshot({ path: `${process.env.AMOUNT_SHOTS}/header-es-${width}.png` });
			}
		}
	});
}
