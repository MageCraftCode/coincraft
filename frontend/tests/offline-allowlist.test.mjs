import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { stripTypeScriptTypes } from 'node:module';
import test from 'node:test';
import vm from 'node:vm';

const source = await readFile(new URL('../src/lib/offline/types.ts', import.meta.url), 'utf8');
const code = stripTypeScriptTypes(source, { mode: 'strip' })
	.replaceAll('export function ', 'function ')
	.replaceAll('export const ', 'const ')
	.concat(`
module.exports = {
	offlineProfile,
	offlineAccount: typeof offlineAccount === 'undefined' ? undefined : offlineAccount,
	offlineCategory: typeof offlineCategory === 'undefined' ? undefined : offlineCategory,
	offlineTag: typeof offlineTag === 'undefined' ? undefined : offlineTag,
	offlineEntry: typeof offlineEntry === 'undefined' ? undefined : offlineEntry
};`);
const module = { exports: {} };
vm.runInNewContext(code, { module }, { filename: 'offline/types.ts' });
const mappers = module.exports;

test('offline storage maps profile and financial/reference data through explicit allowlists', () => {
	assert.equal(typeof mappers.offlineAccount, 'function', 'accounts need an explicit persistence mapper');
	assert.equal(typeof mappers.offlineCategory, 'function', 'categories need an explicit persistence mapper');
	assert.equal(typeof mappers.offlineTag, 'function', 'tags need an explicit persistence mapper');
	assert.equal(typeof mappers.offlineEntry, 'function', 'entries need an explicit persistence mapper');

	const persisted = JSON.parse(JSON.stringify({
		profile: mappers.offlineProfile({
			id: 'synthetic-user',
			display_name: 'Synthetic',
			hidden_accounts: [],
			language: 'en',
			main_currency: 'CRC',
			month_start_day: 1,
			theme: 'dark',
			timezone: 'America/Costa_Rica',
			email: 'marker-session',
			api_token: 'marker-api-token',
			session: 'marker-session-value',
			unexpected_secret: 'marker-profile-secret'
		}),
		account: mappers.offlineAccount({
			access: 'owner',
			archived: false,
			balance: '10.2500',
			balance_limit: '20.0000',
			balance_main: '10.2500',
			below_limit: false,
			currency: 'CRC',
			hidden: false,
			id: 'synthetic-account',
			initial_balance: '0.0000',
			name: 'Synthetic account',
			shared: false,
			sort_order: 0,
			type: 'cash',
			bank: 'marker-bank',
			last4: 'marker-last4',
			api_token: 'marker-api-token',
			session: 'marker-session-value',
			unexpected_secret: 'marker-account-secret'
		}),
		category: mappers.offlineCategory({
			archived: false,
			color: '#123456',
			icon: 'circle',
			id: 'synthetic-category',
			kind: 'expense',
			name: 'Synthetic category',
			system: false,
			api_token: 'marker-api-token',
			session: 'marker-session-value',
			unexpected_secret: 'marker-category-secret'
		}),
		tag: mappers.offlineTag({
			archived: false,
			id: 'synthetic-tag',
			name: 'Synthetic tag',
			api_token: 'marker-api-token',
			session: 'marker-session-value',
			unexpected_secret: 'marker-tag-secret'
		}),
		entry: mappers.offlineEntry({
			account_id: 'synthetic-account',
			amount: '-10.2500',
			amount_main: '-10.2500',
			category: {
				id: 'synthetic-category',
				name: 'Synthetic category',
				original: 'Synthetic original',
				owner: 'Synthetic owner',
				system: false,
				api_token: 'marker-api-token',
				unexpected_secret: 'marker-category-ref-secret'
			},
			created_by_me: true,
			currency: 'CRC',
			description: 'Synthetic expense',
			fx_override: 'marker-fx-secret',
			id: 'synthetic-entry',
			installment: { n: 2, no: 1, paid: 1, plan_id: 'synthetic-plan', remaining_after: '10.2500', total: '20.5000', unexpected_secret: 'marker-installment-secret' },
			is_split_parent: false,
			kind: 'expense',
			location: { name: 'marker-location-secret' },
			main_currency: 'CRC',
			occurred_at: '2026-11-17T12:00:00Z',
			occurred_local: '2026-11-17T06:00',
			occurrence_date: '2026-11-17',
			one_sided_transfer: false,
			original_amount: 'marker-original-amount',
			original_currency: 'USD',
			planned: false,
			remind_at: 'marker-reminder',
			remind_local: 'marker-reminder-local',
			review_state: 'none',
			rule_id: 'marker-rule-secret',
			shared: false,
			source: 'marker-source-secret',
			split_parent_id: null,
			tags: [{ id: 'synthetic-tag', name: 'Synthetic tag', api_token: 'marker-api-token', session: 'marker-session-value' }],
			time_known: true,
			transfer_pair_id: null,
			unexpected_secret: 'marker-entry-secret',
			when: '17/11/26 06:00',
			api_token: 'marker-api-token',
			session: 'marker-session-value'
		})
	}));

	assert.deepEqual(Object.keys(persisted.profile).sort(), ['display_name', 'hidden_accounts', 'language', 'main_currency', 'month_start_day', 'theme', 'timezone', 'userId'].sort());
	assert.deepEqual(Object.keys(persisted.account).sort(), ['access', 'archived', 'balance', 'balance_limit', 'balance_main', 'below_limit', 'currency', 'hidden', 'id', 'initial_balance', 'name', 'shared', 'sort_order', 'type'].sort());
	assert.deepEqual(Object.keys(persisted.category).sort(), ['archived', 'color', 'icon', 'id', 'kind', 'name', 'system'].sort());
	assert.deepEqual(Object.keys(persisted.tag).sort(), ['archived', 'id', 'name'].sort());
	assert.deepEqual(Object.keys(persisted.entry).sort(), ['account_id', 'amount', 'amount_main', 'category', 'created_by_me', 'currency', 'description', 'id', 'installment', 'is_split_parent', 'kind', 'main_currency', 'occurred_at', 'occurred_local', 'occurrence_date', 'one_sided_transfer', 'planned', 'review_state', 'shared', 'split_parent_id', 'tags', 'time_known', 'transfer_pair_id', 'when'].sort());
	assert.deepEqual(persisted.entry.category, { id: 'synthetic-category', name: 'Synthetic category', original: 'Synthetic original', owner: 'Synthetic owner', system: false });
	assert.deepEqual(persisted.entry.tags, [{ id: 'synthetic-tag', name: 'Synthetic tag' }]);
	assert.deepEqual(persisted.entry.installment, { n: 2, no: 1, paid: 1, plan_id: 'synthetic-plan', remaining_after: '10.2500', total: '20.5000' });
	assert.equal(JSON.stringify(persisted).includes('marker-'), false, 'synthetic unapproved fields must not persist');
	assert.equal(persisted.entry.amount, '-10.2500', 'Decimal amounts remain exact strings');
	assert.equal(persisted.entry.occurred_at, '2026-11-17T12:00:00Z', 'timestamps remain exact strings');
});
