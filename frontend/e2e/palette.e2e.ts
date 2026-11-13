import { expect, test } from '@playwright/test';
import { deltaE, fallbackColors, hue, neighbourDeltaE, sliceColors } from '../src/lib/palette';


test('palette_has_no_red_or_green', () => {
	for (const c of fallbackColors) expect(hue(c) < 15 || hue(c) >= 345 || (hue(c) >= 70 && hue(c) <= 170), c).toBe(false);
});

test('palette_colors_are_pairwise_distinct', () => {
	for (const a of fallbackColors) for (const b of fallbackColors) if (a !== b) expect(deltaE(a, b), `${a} ${b}`).toBeGreaterThanOrEqual(15);
});

test('slice_colors_unique_not_near_and_deterministic', () => {
	const ids = Array.from({ length: 300 }, (_, i) => `id-${i}`);
	for (let size = 2; size <= 10; size++)
		for (let start = 0; start + size <= 290; start += 3) {
			const slices = ids.slice(start, start + size).map((id) => ({ id }));
			const colors = sliceColors(slices);
			expect(sliceColors(slices)).toEqual(colors);
			expect(new Set(colors).size, `${size}:${start} unique`).toBe(size);
			for (let i = 0; i < size; i++) expect(deltaE(colors[(i + size - 1) % size], colors[i]), `${size}:${start}:${i}`).toBeGreaterThanOrEqual(neighbourDeltaE);
		}
	expect(sliceColors([{ id: 'a' }, { id: null }])[1]).toBe('#64748b');
});

test('slice_colors_past_the_palette_repeat_but_never_adjacent', () => {
	const colors = sliceColors(Array.from({ length: 14 }, (_, i) => ({ id: `x-${i}` })));
	for (let i = 0; i < 14; i++) expect(colors[i]).not.toBe(colors[(i + 13) % 14]);
	expect(new Set(colors).size).toBe(fallbackColors.length);
});

test('slice_colors_ignore_stored_category_color', () => {
	const own = [{ id: 'a', color: '#123456' }, { id: 'b', color: '#ef4444' }, { id: 'c' }];
	expect(sliceColors(own)).toEqual(sliceColors(own.map(({ id }) => ({ id }))));
	expect(sliceColors(own)).not.toContain('#123456');
});
