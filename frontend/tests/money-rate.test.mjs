import assert from 'node:assert/strict';
import test from 'node:test';
import { rate } from '../src/lib/money.ts';

test('rate rounds half up to the asked decimals and never uses floats', () => {
	assert.equal(rate('10000.00', '19.90'), '502.513');
	assert.equal(rate('10000.00', '19.90', 2), '502.51');
	assert.equal(rate('25000', '48.75', 2), '512.82');
	assert.equal(rate('1.005', '1', 2), '1.01');
	assert.equal(rate('10000', '0'), null);
});
