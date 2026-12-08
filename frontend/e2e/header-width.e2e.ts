import { expect, test } from '@playwright/test';
import { makeUser, uniq } from './helpers';

// Every 10 px from lg (sidebar and full header) through xl (the Show planned label appears at 1280), plus 1279 and a wide one.
const WIDTHS = [...Array.from({ length: 30 }, (_, i) => 1024 + i * 10), 1279, 1440].sort((a, b) => a - b);
// The last page has no period controls.
const ROUTES = ['/entries', '/graphs/expenses', '/planning', '/locations', '/settings'];
// September is the longest month name in Spanish; the range is the longest period text.
const PERIODS = [{ month: '2026-09' }, { month: null, from: '2026-01-01', to: '2026-09-30' }];

for (const lang of ['en', 'es'] as const) {
	test(`header_fits_the_page_${lang}`, async ({ page }, info) => {
		test.skip(info.project.name !== 'desktop');
		await makeUser(page, uniq(`e2e-header-${lang}@example.test`), lang);
		const origin = new URL(info.project.use.baseURL!).origin;
		const account = await (await page.request.post('/api/accounts', { data: { name: 'E2E Header', currency: 'CRC', type: 'bank', initial_balance: '0' }, headers: { origin } })).json();
		await page.goto('/entries'); // storage needs a real origin
		const failures: string[] = [];
		// "Custom" (an account hidden) is one word that cannot wrap, unlike "All accounts".
		for (const hidden of [false, true]) {
			const patch = await page.request.patch('/api/me', { data: { hidden_accounts: hidden ? [account.id] : [] }, headers: { origin } });
			expect(patch.ok(), await patch.text()).toBe(true);
			for (const period of PERIODS) {
				await page.evaluate((p) => localStorage.setItem('pw.period', JSON.stringify({ ...p, includePlanned: true })), period);
				for (const route of ROUTES) {
					await page.goto(route);
					await expect(page.getByRole('button', { name: /^(Show planned|Mostrar planificados)$/ })).toBeVisible();
					if (hidden && route !== '/settings') await expect(page.getByRole('button', { name: /^(Custom|Personalizado)/ }).first()).toBeVisible();
					for (const width of WIDTHS) {
						await page.setViewportSize({ width, height: 900 });
						const [cut, scroll, header, bell] = await page.evaluate(() => {
							const h = document.querySelector('header h1')!;
							const bellBtn = document.querySelector('header [aria-haspopup="dialog"]')!.getBoundingClientRect();
							return [h.scrollWidth - h.clientWidth, document.documentElement.scrollWidth - document.documentElement.clientWidth, document.querySelector('header')!.scrollWidth - document.querySelector('header')!.clientWidth, bellBtn.right - document.documentElement.clientWidth];
						});
						const where = `${lang} ${hidden ? 'custom' : 'all'} ${route} ${JSON.stringify(period)} ${width}px`;
						// The title is only allowed to shorten where the header cannot hold it: around 1024 to 1040 px.
						if (cut > 0 && width >= 1100) failures.push(`${where}: title cut by ${cut}`);
						if (scroll > 0 || header > 0 || bell > 0) failures.push(`${where}: page +${scroll}, header +${header}, bell past the edge ${bell}`);
					}
				}
			}
		}
		// Screenshots for the review: the Spanish header with an account hidden.
		if (process.env.FIX_SHOTS && lang === 'es') {
			await page.request.patch('/api/me', { data: { hidden_accounts: [account.id] }, headers: { origin } });
			await page.evaluate(() => localStorage.setItem('pw.period', JSON.stringify({ month: '2026-09', includePlanned: true })));
			await page.goto('/entries');
			await expect(page.getByRole('button', { name: /^Personalizado/ }).first()).toBeVisible();
			for (const width of [1024, 1100, 1280]) {
				await page.setViewportSize({ width, height: 900 });
				await page.locator('header').screenshot({ path: `${process.env.FIX_SHOTS}/header-custom-es-${width}-${process.env.FIX_TAG}.png` });
			}
		}
		expect(failures).toEqual([]);
	});
}
