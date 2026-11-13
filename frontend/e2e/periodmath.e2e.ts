import { expect, test } from '@playwright/test';
import { dayAxis } from '../src/lib/dayScale.ts';
import { labelOf, periodBounds } from '../src/lib/periodMath.ts';
import { makeUser, uniq } from './helpers';

// The UI twin of backend period.rs must give the very bounds the API sums, across a year rollover and February.
test('ui_period_bounds_equal_backend_from_to', async ({ page }, info) => {
	test.skip(info.project.name !== 'desktop', 'pure API parity, once is enough');
	await makeUser(page, uniq('e2e-pm@example.test'));
	const origin = new URL(info.project.use.baseURL!).origin;
	for (const day of [1, 15, 28]) {
		const res = await page.request.patch('/api/me', { data: { month_start_day: day }, headers: { origin } });
		expect(res.ok(), await res.text()).toBe(true);
		for (const label of ['2026-12', '2027-01', '2027-02', '2028-02']) {
			const s = await (await page.request.get(`/api/summary?month=${label}`)).json();
			const b = periodBounds(label, day);
			expect([s.from, s.to], `${label} / ${day}`).toEqual([b.from, b.to]);
			expect(labelOf(b.from, day)).toBe(label);
			const last = new Date(Date.parse(`${b.to}T00:00:00Z`) - 864e5).toISOString().slice(0, 10);
			expect(labelOf(last, day)).toBe(label);
		}
	}
});

const dates = (from: string, n: number) => Array.from({ length: n }, (_, i) => new Date(Date.parse(`${from}T00:00:00Z`) + i * 864e5).toISOString().slice(0, 10));
const mon = (d: string) => d.slice(5, 7);

test('day_axis_wraps_labels_and_tags', () => {
	// 15 Nov - 14 Dec: labels at the first column, every 7th, and the change; none right before the change
	const wrap = dayAxis(dates('2026-11-15', 30), mon);
	const shown = (a: ReturnType<typeof dayAxis>, d: string[]) => d.filter((_, i) => a[i].label).map((x) => x.slice(8));
	const d = dates('2026-11-15', 30);
	expect(shown(wrap, d)).toEqual(['15', '22', '01', '08']);
	expect(wrap.filter((a) => a.divider)).toHaveLength(1);
	expect(wrap.filter((a) => a.tag).map((a) => a.tag)).toEqual(['11', '12']);
	// a plain calendar month: no divider, no tags
	const plain = dayAxis(dates('2026-11-01', 30), mon);
	expect(plain.some((a) => a.divider || a.tag)).toBe(false);
	expect(shown(plain, dates('2026-11-01', 30))).toEqual(['01', '08', '15', '22', '29']);
});
