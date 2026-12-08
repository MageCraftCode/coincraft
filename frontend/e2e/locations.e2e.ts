import { expect, test, type Page, type TestInfo } from '@playwright/test';
import { crToday, makeUser, uniq, crAt } from './helpers';

const origin = (info: TestInfo) => new URL(info.project.use.baseURL!).origin;
const pixel = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=', 'base64');

async function post(page: Page, info: TestInfo, path: string, data: object) {
	const response = await page.request.post(path, { data, headers: { origin: origin(info) } });
	expect(response.ok(), await response.text()).toBe(true);
	return response.json();
}

async function setup(page: Page, info: TestInfo, suffix: string) {
	await makeUser(page, uniq(`e2e-locations-${suffix}-${info.project.name}@example.test`));
	const account = (await post(page, info, '/api/accounts', { name: 'E2E locations', currency: 'CRC', type: 'bank', initial_balance: '0' })) as { id: string };
	const category = (await post(page, info, '/api/categories', { name: 'E2E places', kind: 'expense' })) as { id: string };
	const entry = (description: string, latitude: string, longitude: string) => post(page, info, '/api/entries', {
		kind: 'expense', amount: '10', account_id: account.id, category_id: category.id, description,
		occurred_at: crAt('00:10'), location: { latitude, longitude }, idempotency_key: crypto.randomUUID()
	});
	return { entry };
}

test.beforeEach(async ({ page }) => {
	await page.route('https://tile.openstreetmap.org/**', (route) => route.fulfill({ contentType: 'image/png', body: pixel }));
});

test('pins_and_list', async ({ page }, info) => {
	const { entry } = await setup(page, info, 'pins');
	await entry('E2E place one', '9.935', '-84.091');
	await entry('E2E place two', '9.955', '-84.092');
	await page.goto('/locations');
	const list = page.getByRole('list', { name: /In this area|En esta área/ });
	await expect(list).toContainText('E2E place one');
	await expect(list).toContainText('E2E place two');
	await expect(page.locator('.leaflet-marker-icon[title="E2E places"]')).toHaveCount(2);
});

test('list_follows_bounds', async ({ page }, info) => {
	const { entry } = await setup(page, info, 'bounds');
	await entry('E2E near', '9.935', '-84.091');
	await entry('E2E far', '10.935', '-85.091');
	await page.goto('/locations');
	const list = page.getByRole('list', { name: /In this area|En esta área/ });
	// The page fits the map to both pins with a zoom animation, and Leaflet silently ignores setView while that runs.
	// The list already shows both pins when the animation starts (bounds are the target ones), so also wait for its end.
	await expect(list).toContainText('E2E near');
	await expect(list).toContainText('E2E far');
	await expect(page.locator('.leaflet-map-pane')).not.toHaveClass(/leaflet-zoom-anim(?!ated)/);
	await page.locator('.leaflet-container').evaluate((node) => (node as HTMLElement & { __map: { setView: (point: [number, number], zoom: number) => void } }).__map.setView([9.935, -84.091], 15));
	await expect(list).toContainText('E2E near');
	await expect(list).not.toContainText('E2E far');
});

test('empty_state', async ({ page }) => {
	await makeUser(page, uniq('e2e-locations-empty@example.test'));
	await page.goto('/locations');
	await expect(page.getByText(/No entries have a location.|Ningún movimiento tiene ubicación./)).toBeVisible();
});

test('locations_390_no_hscroll', async ({ page }, info) => {
	const { entry } = await setup(page, info, 'width');
	await entry('E2E width', '9.935', '-84.091');
	await page.goto('/locations');
	await expect(page.getByTestId('locations-map')).toBeVisible();
	await expect(page.getByText('E2E width')).toBeVisible();
	expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
});

test('list_header_is_above_map', async ({ page }, info) => {
	const { entry } = await setup(page, info, 'stacking');
	await entry('E2E stacking', '9.935', '-84.091');
	await page.goto('/locations');
	const header = page.getByRole('heading', { name: /In this area|En esta área/ });
	await expect(header).toBeVisible();
	expect(await header.evaluate((node) => {
		const { left, top, width, height } = node.getBoundingClientRect();
		return node.contains(document.elementFromPoint(left + width / 2, top + height / 2));
	})).toBe(true);
});
