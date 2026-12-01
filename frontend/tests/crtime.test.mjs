import assert from 'node:assert/strict';
import test from 'node:test';
import { crAtFrom } from '../e2e/crtime.ts';

// Costa Rica is UTC-6 all year.
const cr = (iso) => Date.parse(`${iso}-06:00`);
const cases = [
	['day 1, 03:00 CR', '2026-12-01T03:00:00', '2026-12-01', '02:59'],
	['day 1, 23:30 CR (UTC already Dec 2)', '2026-12-01T23:30:00', '2026-12-01', '23:29'],
	['last day, 23:59 CR', '2026-11-30T23:59:30', '2026-11-30', '23:58'],
	['00:00:30 CR', '2026-12-01T00:00:30', '2026-12-01', '00:00'],
	['mid-month', '2026-12-15T14:00:00', '2026-12-15', '13:59']
];
for (const [name, now, day, clamped] of cases) {
	test(`crAtFrom ${name}`, () => {
		const ms = cr(now);
		// an hour that has not come yet is clamped: same CR day, not in the future
		for (const late of ['23:59', '12:00', '10:00']) {
			const out = crAtFrom(ms, late);
			assert.equal(out.slice(0, 10), day);
			assert.ok(Date.parse(`${out}:00-06:00`) <= ms, `${out} is in the future`);
		}
		assert.equal(crAtFrom(ms, '23:59'), `${day}T${clamped}`);
		assert.equal(crAtFrom(ms, '00:00'), `${day}T00:00`); // an hour already past is kept
		assert.equal(crAtFrom(ms, '12:00', '2026-01-05'), '2026-01-05T12:00'); // other days untouched
	});
}
