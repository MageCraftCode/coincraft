import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { stripTypeScriptTypes } from 'node:module';
import test from 'node:test';
import vm from 'node:vm';

const source = await readFile(new URL('../src/lib/offline/time.ts', import.meta.url), 'utf8');
const code = stripTypeScriptTypes(source.replace(/^import type .*$/m, ''), { mode: 'strip' })
	.replaceAll('export function ', 'function ')
	.concat('\nmodule.exports = { isPlannedNow };');
const module = { exports: {} };
vm.runInNewContext(code, { module, Date });
const { isPlannedNow } = module.exports;

test('an entry is planned by the clock at read time, not by the flag saved at download', () => {
	const now = Date.parse('2026-12-10T12:00:00Z');
	const entry = (kind, occurred_at, projection) => ({ kind, occurred_at, projection });
	assert.equal(isPlannedNow(entry('expense', '2026-12-09T18:00:00Z'), now), false, 'future at download, past now');
	assert.equal(isPlannedNow(entry('expense', '2026-12-12T18:00:00Z'), now), true);
	assert.equal(isPlannedNow(entry('income', '2026-12-10T12:00:01Z'), now), true);
	assert.equal(isPlannedNow(entry('income', '2026-12-10T12:00:00Z'), now), false, 'the backend compares with >');
	assert.equal(isPlannedNow(entry('expense', '2026-12-01T00:00:00Z', { freq: 'weekly' }), now), true, 'an overdue rule preview stays planned');
	assert.equal(isPlannedNow(entry('transfer', '2026-12-12T18:00:00Z'), now), true, 'the flag is not limited to incomes and expenses, like the server');
	assert.equal(isPlannedNow(entry('transfer', '2026-12-09T18:00:00Z'), now), false);
});
