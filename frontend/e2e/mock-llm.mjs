// Stand-in for an OpenAI-compatible LLM endpoint (the admin's "own endpoint"), started by playwright.config.ts.
// Never the real thing: it answers canned JSON, so no mail text leaves the machine. The model name picks the scenario:
//   e2e-model   the pattern that reads the fake mailbox's current layout (the one that says "Total" if the samples do)
//   e2e-stale   always the old layout's pattern (low coverage once the bank changed its mails)
//   e2e-leaky   a pattern with a card number copied in (rejected as personal data)
//   e2e-denied  401, like a wrong key
import { createServer } from 'node:http';

const pattern = (amount, shop) => ({
	domain: 'bncr.fi.cr',
	subject_regex: '(?i)^compra aprobada',
	money_format: 'us',
	kind: 'expense',
	ignore_reason: null,
	fields: { amount: { label: amount }, currency: { fixed: 'CRC' }, date: { regex: 'Fecha: (\\S+)' }, time: null, merchant: { label: shop }, hint: null }
});

// Every pattern request's text, so a test can assert what reached the "provider" (GET /__log).
const log = [];
createServer((req, res) => {
	if (req.method === 'GET' && req.url === '/__log') return void res.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify(log));
	let body = '';
	req.on('data', (c) => (body += c));
	req.on('end', () => {
		if (req.method !== 'POST' || !req.url.endsWith('/chat/completions')) return void res.writeHead(404).end();
		const q = JSON.parse(body);
		if (q.model === 'e2e-denied') return void res.writeHead(401).end();
		const text = JSON.stringify(q.messages);
		if (q.messages[0].content.includes('parsing pattern')) log.push(q.messages.at(-1).content);
		// The domain the samples came from: the user message names it, the system prompt only gives an example.
		const domain = /bancobcr\.com|bancopopular\.fi\.cr|bncr\.fi\.cr/.exec(q.messages.at(-1).content)?.[0] ?? 'bncr.fi.cr';
		let out = 'ok';
		if (q.messages[0].content.includes('parsing pattern')) {
			const p = q.model !== 'e2e-stale' && text.includes('Total:') ? pattern('Total', 'Establecimiento') : pattern('Monto', 'Comercio');
			p.domain = domain;
			if (q.model === 'e2e-leaky') p.fields.hint = { kind: 'card', regex: `terminada en ${'4111'.repeat(4)}` };
			out = JSON.stringify(p);
		}
		res.writeHead(200, { 'content-type': 'application/json' });
		res.end(JSON.stringify({ choices: [{ message: { content: out } }] }));
	});
}).listen(18098, '127.0.0.1');
