import { expect, test } from '@playwright/test';
import { dayScale } from '../src/lib/dayScale';

test('empty_and_all_zero_have_no_bars', () => {
	for (const values of [[], [0, 0, 0]]) {
		const s = dayScale(values, 200);
		expect(s.cap).toBe(1);
		expect(s.size(0)).toBe(0);
		expect(Number.isNaN(s.fade(0))).toBe(false);
	}
});

test('single_value_fills_the_height_without_arrow', () => {
	const s = dayScale([0, 500, 0], 200);
	expect([s.cap, s.size(500), s.over(500)]).toEqual([500, 200, false]);
});

test('all_equal_values_are_not_clipped', () => {
	const s = dayScale([70, 70, 70, 70], 200);
	expect(s.over(70)).toBe(false);
	expect(s.size(70)).toBe(200);
});

test('one_outlier_among_eleven_is_clipped_and_tiny_values_keep_6px', () => {
	const values = [1, 100, 100, 100, 100, 100, 100, 100, 100, 100, 100_000];
	const s = dayScale(values, 200);
	expect(s.cap).toBe(100);
	expect([s.over(100_000), s.over(100)]).toEqual([true, false]);
	expect(s.size(100_000)).toBe(200);
	expect(s.size(1)).toBe(6);
});
