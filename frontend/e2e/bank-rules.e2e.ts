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
	// BAC is open first; the other banks are collapsed.
	const bac = page.locator('details', { has: page.getByText('BAC', { exact: true }) });
	await expect(bac).toHaveJSProperty('open', true);
	await expect(page.getByText('Card purchase').first()).toBeVisible();
	for (const bank of ['Banco Nacional', 'Davivienda']) {
		await expect(page.getByRole('button', { name: bank, exact: true })).toBeVisible();
	}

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
	expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
});

// Pattern rules (regex merchants). The fake mailbox's parsed merchants are fixed, so the checks are date-free.
async function newPatternDialog(page: Page) {
	await page.getByRole('button', { name: 'New rule' }).click();
	const dialog = page.getByRole('dialog', { name: 'New rule' });
	await dialog.getByRole('checkbox', { name: /Pattern \(advanced\)/ }).check();
	return dialog;
}

test('pattern_rule_is_probed_created_and_listed', async ({ page }) => {
	await activeSource(page, 'pattern');
	const dialog = await newPatternDialog(page);
	const input = dialog.getByRole('textbox', { name: 'Pattern', exact: true });
	await input.fill('(comercio|servicio) .*\\d*');
	await dialog.getByRole('button', { name: 'Test' }).click();
	await expect(dialog.getByRole('status')).toContainText('2 merchants match');
	await expect(dialog.getByText('All your emails')).toBeVisible();
	await expect(dialog.getByText('comercio prueba 1')).toBeVisible();
	await expect(dialog.getByText('servicio demo')).toBeVisible();

	// the help dialog opens on top and closes without losing the form
	await dialog.getByRole('button', { name: 'How do they work?' }).click();
	const help = page.getByRole('dialog', { name: 'Advanced patterns' });
	await expect(help).toBeVisible();
	await expect(help.getByRole('heading', { name: 'Cheat sheet' })).toBeVisible();
	await help.getByRole('button', { name: 'Got it' }).click();
	await expect(help).toBeHidden();
	await expect(input).toHaveValue('(comercio|servicio) .*\\d*');

	const cats = (await (await page.request.get('/api/categories')).json()) as { id: string; kind: string; archived: boolean }[];
	await dialog.getByLabel('Category').selectOption(cats.find((c) => c.kind === 'expense' && !c.archived)!.id);
	await dialog.getByRole('button', { name: 'Create rule' }).click();
	await expect(dialog).toBeHidden();
	const row = page.getByRole('listitem').filter({ hasText: '(comercio|servicio) .*\\d*' });
	await expect(row.getByText('Pattern', { exact: true })).toBeVisible();
	const rules = (await (await page.request.get('/api/bank-import/rules')).json()) as { merchant: string; pattern: boolean }[];
	expect(rules.filter((r) => r.pattern).map((r) => r.merchant)).toEqual(['(comercio|servicio) .*\\d*']);
	// a regex is shown as typed: `\d` must not read `\D`
	await row.getByRole('button', { name: /^Edit rule/ }).click();
	const edit = page.getByRole('dialog', { name: 'Edit rule' });
	await expect(edit.getByText('(comercio|servicio) .*\\d*', { exact: true })).toHaveCSS('text-transform', 'none');
	expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
});

test('invalid_and_too_broad_patterns_show_the_error_and_block_saving', async ({ page }) => {
	await activeSource(page, 'patbad');
	const dialog = await newPatternDialog(page);
	const input = dialog.getByRole('textbox', { name: 'Pattern', exact: true });
	await input.fill('(servicio');
	await dialog.getByRole('button', { name: 'Test' }).click();
	await expect(dialog.getByRole('alert')).toContainText('The pattern is not valid');
	await expect(input).toHaveAttribute('aria-invalid', 'true');
	await expect(dialog.getByRole('button', { name: 'Test' })).toBeDisabled();
	await expect(dialog.getByRole('button', { name: 'Create rule' })).toBeDisabled();
	// editing clears it
	await input.fill('(servicio )?');
	await expect(dialog.getByRole('alert')).toHaveCount(0);
	await dialog.getByRole('button', { name: 'Test' }).click();
	await expect(dialog.getByRole('alert')).toContainText('Too broad');
});
