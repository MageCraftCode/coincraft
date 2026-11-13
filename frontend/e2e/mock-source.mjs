// Local stand-in for the import source (GET only), serving the recorded anonymized fixtures
// with the same paging rules as the Rust test mock. Started by playwright.config.ts.
import { readFileSync } from 'node:fs';
import { createServer } from 'node:http';

const dir = new URL('../../backend/crates/import_ext/tests/fixtures/recorded/', import.meta.url);
const load = (name) => JSON.parse(readFileSync(new URL(name, dir), 'utf8'));
const base = 'http://127.0.0.1:18099';

createServer((req, res) => {
	const url = new URL(req.url, base);
	const q = (k) => url.searchParams.get(k);
	const send = (body, headers = {}) => {
		res.writeHead(200, { 'content-type': 'application/json', ...headers });
		res.end(JSON.stringify(body));
	};
	if (req.method !== 'GET' || !req.headers.authorization?.startsWith('Basic ')) {
		res.writeHead(req.method === 'GET' ? 401 : 405).end();
		return;
	}
	// The token picks the scenario (the e2e user chooses it): `reject` and `boom` fail the entries
	// stage with 401 / 500; `longname` gives one category a 300-character unbroken name.
	const token = Buffer.from(req.headers.authorization.slice(6), 'base64').toString().replace(/:$/, '');
	if (url.pathname === '/entries' && token === 'reject') return void res.writeHead(401).end();
	if (url.pathname === '/entries' && token === 'boom') return void res.writeHead(500).end();
	switch (url.pathname) {
		case '/me':
			return send(load('me.json'));
		case '/categories':
			return send(load('categories.json').map((c) => (token === 'longname' && c.id === '2' ? { ...c, name: 'x'.repeat(300) } : c)));
		case '/budgets': {
			if (token === 'nobudgets') return void res.writeHead(404).end();
			// Synthetic: one budget that imports, one that is listed as unsupported.
			const cat = load('categories.json').find((c) => c.type === 'expense');
			const rec = { frequency: 'monthly', interval: 1, start: '2026-01-01' };
			return send([
				{ id: '900-0', name: 'E2E groceries', limit: 1000, type: 'regular', rollover: true, currency: { code: load('me.json').currency.main }, recurrence: rec, categories: [cat.id] },
				{ id: '901-0', name: 'E2E share', limit: 10, percent: 10, type: 'percent', recurrence: rec, categories: [cat.id] }
			]);
		}
		case '/accounts':
		case '/tags':
			return send(load(`${url.pathname.slice(1)}.json`));
		case '/categories/sums':
			return send(load('category_sums.json')[(q('from') ?? '').slice(0, 7)] ?? []);
		case '/entries': {
			const [from, to] = [q('from') ?? '', q('to') ?? '9'];
			const per = Number(q('per_page') ?? 50);
			const page = Number(q('page') ?? 0);
			const rows = load('entries.json').filter((e) => from <= e.date && e.date <= to);
			const headers = {};
			if ((page + 1) * per < rows.length) {
				const rest = [...url.searchParams].filter(([k]) => k !== 'page').map(([k, v]) => `${k}=${v}`);
				headers.link = `</entries?${rest.join('&')}&page=${page + 1}>; rel="next"`;
			}
			return send(rows.slice(page * per, (page + 1) * per), headers);
		}
		default:
			res.writeHead(404).end();
	}
}).listen(18099, '127.0.0.1');
