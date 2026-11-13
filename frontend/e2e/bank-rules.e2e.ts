import { expect, test, type Page } from '@playwright/test';
import { makeUser, uniq } from './helpers';

// Same fake mailbox as bank-import.e2e.ts (cargo feature `e2e-fake-mail`).
const APP_PASSWORD = 'e2e fake app password';
const origin = (page: Page) => ({ origin: new URL(test.info().project.use.baseURL!).origin });

async function activeSource(page: Page, tag: string) {
	await makeUser(page, uniq(`e2e-rules-${tag}-${test.info().project.name}@example.test`));
	const put = await page.request.put('/api/bank-import/source', { data: { address: 'titular.prueba@example.com', password: APP_PASSWORD }, headers: origin(page) });
	expect(put.ok(), await put.text()).toBe(true);
	await page.request.put('/api/bank-import/source', { data: { address: 'titular.prueba@example.com', book_from: '2000-01-01' }, headers: origin(page) });
	expect((await page.request.post('/api/bank-import/dry-run', { headers: origin(page) })).ok()).toBe(true);
	expect((await page.request.post('/api/bank-import/activate', { headers: origin(page) })).ok()).toBe(true);
	await page.goto('/settings?tab=bank-import');
	await expect(page.getByRole('heading', { name: 'Default rules' })).toBeVisible();
}

test('default_rules_are_visible_overridable_and_fixed_ones_locked', async ({ page }) => {
	await activeSource(page, 'main');
	const status = page.getByRole('status').filter({ hasText: 'rules ·' });
	await expect(status).toContainText('0 modified');
	// BAC is open first; Promerica and DAVIbank are collapsed
	const bac = page.locator('details', { has: page.getByText('BAC', { exact: true }) });
	await expect(bac).toHaveJSProperty('open', true);
	await expect(page.getByText('Card purchase').first()).toBeVisible();

	// a category rule: pick one, it shows Modified and persists
	const select = page.getByLabel('Default category of Card purchase').first();
	const cats = (await (await page.request.get('/api/categories')).json()) as { id: string; name: string; kind: string; archived: boolean }[];
	const expense = cats.find((c) => c.kind === 'expense' && !c.archived)!;
	await select.selectOption(expense.id);
	await expect(bac.getByText('Modified', { exact: true })).toBeVisible();
	await expect(status).toContainText('1 modified');
	await page.reload();
	await expect(page.getByLabel('Default category of Card purchase').first()).toHaveValue(expense.id);
	await page.getByRole('button', { name: 'Restore default: Card purchase' }).first().click();
	await expect(page.getByLabel('Default category of Card purchase').first()).toHaveValue('');
	await expect(status).toContainText('0 modified');

	// an ignore rule: Send to Review, then restore
	const seg = page.getByRole('radiogroup', { name: 'What to do with these emails' }).nth(1);
	await expect(seg.getByRole('radio', { name: 'Ignore' })).toHaveAttribute('aria-checked', 'true');
	await seg.getByRole('radio', { name: 'Send to Review' }).click();
	await expect(seg.getByRole('radio', { name: 'Send to Review' })).toHaveAttribute('aria-checked', 'true');
	const rules = (await (await page.request.get('/api/bank-import/template-rules')).json()) as { id: string; ignore_to_review: boolean }[];
	expect(rules.filter((r) => r.ignore_to_review).map((r) => r.id)).toEqual(['bac.security']);

	// a fixed rule has no control, only the reason
	await expect(page.getByText('Fixed. No money moved.').first()).toBeVisible();
	const refused = await page.request.put('/api/bank-import/template-rules/bac.sinpe.rejected', { data: { ignore_to_review: true }, headers: origin(page) });
	expect(refused.status()).toBe(403);

	// search narrows to matches and hides the other sections; chips filter too
	await page.getByRole('searchbox', { name: 'Search rules' }).fill('sinpe');
	await expect(page.getByRole('status').filter({ hasText: 'Results for' })).toContainText('«sinpe»');
	await expect(page.getByRole('heading', { name: 'Shared patterns (AI)' })).toHaveCount(0);
	await page.getByRole('searchbox', { name: 'Search rules' }).fill('zzzz');
	await expect(page.getByText('No rule matches.')).toBeVisible();
	await page.getByRole('searchbox', { name: 'Search rules' }).fill('');
	await page.getByRole('button', { name: /^Modified · 1$/ }).click();
	await expect(page.getByText('Security notice')).toHaveCount(1);
	await page.getByRole('button', { name: 'All', exact: true }).click();

	// the other two sections, read-only / empty for a new user
	await expect(page.getByRole('heading', { name: 'Shared patterns (AI)' })).toBeVisible();
	await page.getByText('How emails are joined').click();
	await expect(page.getByText('Same reference between SINPE and transfer notices.')).toBeVisible();
	expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
});
