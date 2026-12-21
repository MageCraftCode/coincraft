import assert from 'node:assert/strict';
import test from 'node:test';
import { installmentPreview } from '../src/lib/installments.ts';

test('commission timing changes the schedule without changing the total', () => {
	for (const [input, percent] of [['36', false], ['3', true]]) {
		for (const upfront of [false, true]) {
			const plan = installmentPreview('1200', 12, { input, percent, upfront });
			assert.equal(plan.total, '1236.0000');
			assert.equal(plan.first, upfront ? '136.0000' : '103.0000');
			assert.equal(plan.last, upfront ? '100.0000' : '103.0000');
		}
	}
});

test('percentage ties round to even cents and the final installment absorbs the remainder', () => {
	const fee = { input: '1', percent: true, upfront: false };
	assert.equal(installmentPreview('0.50', 2, fee).fee, '0.0000');
	assert.equal(installmentPreview('1.50', 2, fee).fee, '0.0200');
	assert.equal(installmentPreview('2.50', 2, fee).fee, '0.0200');
	assert.equal(installmentPreview('100', 3, fee).last, '33.6600');
	assert.deepEqual(installmentPreview('100', 3, { ...fee, input: '0' }), installmentPreview('100', 3));
});

test('invalid commissions, overflow and tiny payments cannot be submitted', () => {
	const fee = { input: '1', percent: false, upfront: true };
	for (const input of ['-1', '1e2', '1.', '', '1.00001', '9'.repeat(16)]) {
		assert.equal(installmentPreview('100', 2, { ...fee, input }), null);
	}
	assert.equal(installmentPreview('999999999999999', 2, fee), null);
	assert.equal(installmentPreview('0.01', 2, fee), null);
});
