import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { stripTypeScriptTypes } from 'node:module';
import test from 'node:test';
import vm from 'node:vm';

const source = await readFile(new URL('../src/lib/periodMath.ts', import.meta.url), 'utf8');
const code = stripTypeScriptTypes(source, { mode: 'strip' })
	.replaceAll('export const ', 'const ')
	.replaceAll('export function ', 'function ')
	.concat("\nmodule.exports = { rollingLabels: typeof rollingLabels === 'undefined' ? undefined : rollingLabels, periodBounds };");
const module = { exports: {} };
vm.runInNewContext(code, { module, Date });
const { rollingLabels, periodBounds } = module.exports;

function localDate(instant, timezone) {
	const parts = Object.fromEntries(new Intl.DateTimeFormat('en-US', { timeZone: timezone, year: 'numeric', month: '2-digit', day: '2-digit' }).formatToParts(new Date(instant)).map(({ type, value }) => [type, value]));
	return `${parts.year}-${parts.month}-${parts.day}`;
}

test('rolling financial months follow the saved timezone, month start day, rollover and DST', () => {
	assert.equal(typeof rollingLabels, 'function', 'rolling financial periods must be a reusable date helper');
	assert.deepEqual(Array.from(rollingLabels(localDate('2026-11-19T13:00:00Z', 'Pacific/Kiritimati'), 20)), ['2026-09', '2026-10', '2026-11']);
	assert.deepEqual(Array.from(rollingLabels('2026-11-14', 15)), ['2026-08', '2026-09', '2026-10']);
	assert.deepEqual(Array.from(rollingLabels('2026-11-15', 15)), ['2026-09', '2026-10', '2026-11']);
	assert.deepEqual(Array.from(rollingLabels(localDate('2026-11-01T04:30:00Z', 'America/Costa_Rica'), 1)), ['2026-08', '2026-09', '2026-10']);
	assert.deepEqual(Array.from(rollingLabels(localDate('2026-11-01T04:30:00Z', 'Asia/Tokyo'), 1)), ['2026-09', '2026-10', '2026-11']);
	assert.equal(localDate('2026-03-08T06:59:00Z', 'America/New_York'), '2026-03-08');
	assert.equal(localDate('2026-03-08T07:01:00Z', 'America/New_York'), '2026-03-08');
	assert.deepEqual(Array.from(rollingLabels(localDate('2026-03-08T06:59:00Z', 'America/New_York'), 8)), ['2026-01', '2026-02', '2026-03']);
	assert.deepEqual({ ...periodBounds('2026-11', 20) }, { from: '2026-11-20', to: '2026-12-20' });
});
