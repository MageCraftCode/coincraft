import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { expect, test } from '@playwright/test';
import ts from 'typescript';

test.use({ serviceWorkers: 'block' });

const compile = (path: URL) =>
	ts.transpileModule(readFileSync(fileURLToPath(path), 'utf8'), {
		compilerOptions: { module: ts.ModuleKind.ESNext, target: ts.ScriptTarget.ES2022 }
	}).outputText;

const dbModule = compile(new URL('../src/lib/offline/db.ts', import.meta.url)).replace(
	"from './types.ts';",
	"from '/__offline_test/types.js';"
);
const typesModule = compile(new URL('../src/lib/offline/types.ts', import.meta.url));

test('revoking an account invalidates an all-time cached review summary but preserves local state', async ({ page }) => {
	await page.addInitScript(() => {
		if (navigator.storage && typeof navigator.storage.persist === 'function') {
			Object.defineProperty(navigator.storage, 'persist', { configurable: true, value: () => Promise.resolve(false) });
		}
	});
	await page.route('**/__offline_test/db.js', (route) => route.fulfill({ contentType: 'text/javascript', body: dbModule }));
	await page.route('**/__offline_test/types.js', (route) => route.fulfill({ contentType: 'text/javascript', body: typesModule }));
	// The login layout asynchronously retires the active offline identity.
	await page.route('**/__offline_test/fixture', (route) => route.fulfill({ contentType: 'text/html', body: '<!doctype html><title>Offline database fixture</title>' }));
	await page.goto('/__offline_test/fixture');

	const userId = 'synthetic-local-review';
	const profile = {
		userId,
		display_name: 'Synthetic local review',
		hidden_accounts: [],
		language: 'en',
		main_currency: 'CRC',
		month_start_day: 1,
		theme: 'dark',
		timezone: 'America/Costa_Rica'
	};
	const snapshotKey = `${userId}:2026-06-01:2026-07-01`;
	await page.evaluate(
		async ({ profile, userId, snapshotKey }) => {
			const dbModulePath = '/__offline_test/db.js';
			const dbModule = await import(dbModulePath);
			await dbModule.enableOffline(profile);
			const db = await new Promise<IDBDatabase>((resolve, reject) => {
				const request = indexedDB.open('coincraft-offline', 1);
				request.onsuccess = () => resolve(request.result);
				request.onerror = () => reject(request.error);
			});
			await new Promise<void>((resolve, reject) => {
				const tx = db.transaction(['snapshots', 'outbox', 'coverage'], 'readwrite');
				tx.objectStore('snapshots').put({
					key: snapshotKey,
					userId,
					from: '2026-06-01',
					to: '2026-07-01',
					kind: 'extra',
					summaryExclude: 'cached-exclude',
					entries: [],
					summary: { to_review: 1 },
					summaryWithPlanned: { to_review: 1, expenses: '50.00' },
					accounts: [{ id: 'allowed' }, { id: 'revoked' }],
					categories: [],
					tags: [],
					capturedStartedAt: '2026-11-17T00:00:00.000Z',
					capturedAt: '2026-11-17T00:00:00.000Z'
				});
				tx.objectStore('outbox').put({ id: 'synthetic-outbox-sentinel', userId, value: 'preserve' });
				tx.objectStore('coverage').put({ userId, ranges: [], lastAttemptAt: '2026-11-17T00:00:00.000Z', lastSuccessfulAt: '2026-11-16T00:00:00.000Z', lastError: null });
				tx.oncomplete = () => resolve();
				tx.onabort = () => reject(tx.error);
				tx.onerror = () => reject(tx.error);
			});
			db.close();
		},
		{ profile, userId, snapshotKey }
	);

	const actual = await page.evaluate(async ({ userId, snapshotKey }) => {
		const dbModulePath = '/__offline_test/db.js';
		const dbModule = await import(dbModulePath);
		await dbModule.reconcileCachedAccounts(userId, [{ id: 'allowed' }]);
		const db = await new Promise<IDBDatabase>((resolve, reject) => {
			const request = indexedDB.open('coincraft-offline', 1);
			request.onsuccess = () => resolve(request.result);
			request.onerror = () => reject(request.error);
		});
		const [snapshot, outbox, coverage] = await new Promise<[unknown, unknown, unknown]>((resolve, reject) => {
			const tx = db.transaction(['snapshots', 'outbox', 'coverage'], 'readonly');
			const snapshotRequest = tx.objectStore('snapshots').get(snapshotKey);
			const outboxRequest = tx.objectStore('outbox').get('synthetic-outbox-sentinel');
			const coverageRequest = tx.objectStore('coverage').get(userId);
			let snapshotResult: unknown;
			let outboxResult: unknown;
			let coverageResult: unknown;
			snapshotRequest.onsuccess = () => (snapshotResult = snapshotRequest.result);
			outboxRequest.onsuccess = () => (outboxResult = outboxRequest.result);
			coverageRequest.onsuccess = () => (coverageResult = coverageRequest.result);
			tx.oncomplete = () => resolve([snapshotResult, outboxResult, coverageResult]);
			tx.onabort = () => reject(tx.error);
			tx.onerror = () => reject(tx.error);
		});
		db.close();
		return {
			snapshot,
			outbox,
			coverage,
			profile: await dbModule.activeOfflineProfile(),
			preference: await dbModule.offlinePreference(userId)
		};
	}, { userId, snapshotKey });

	expect(actual.snapshot).toMatchObject({
		summary: null,
		summaryWithPlanned: null,
		summaryExclude: '__access_changed__',
		entries: [],
		accounts: [{ id: 'allowed' }]
	});
	expect(actual.outbox).toEqual({ id: 'synthetic-outbox-sentinel', userId, value: 'preserve' });
	expect(actual.coverage).toEqual({
		userId,
		ranges: [],
		lastAttemptAt: '2026-11-17T00:00:00.000Z',
		lastSuccessfulAt: '2026-11-16T00:00:00.000Z',
		lastError: null
	});
	expect(actual.profile).toEqual(profile);
	expect(actual.preference.enabled).toBe(true);
});
