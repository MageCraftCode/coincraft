import { createHash, randomBytes } from 'node:crypto';
import { expect, test, type APIRequestContext, type Page } from '@playwright/test';
import { HASH_WAIT, makeUser, uniq } from './helpers';

const CALLBACK = 'https://claude.ai/api/mcp/auth_callback';
const b64url = (b: Buffer) => b.toString('base64url');

/** A client as the Claude app behaves: registers itself, then sends the user to /oauth/authorize with PKCE. */
async function register(request: APIRequestContext, baseURL: string) {
	const res = await request.post('/oauth/register', { data: { client_name: 'Claude', redirect_uris: [CALLBACK] } });
	expect(res.status()).toBe(201);
	const { client_id } = await res.json();
	const verifier = b64url(randomBytes(32));
	const url = `/oauth/authorize?${new URLSearchParams({ response_type: 'code', client_id, redirect_uri: CALLBACK, code_challenge: b64url(createHash('sha256').update(verifier).digest()), code_challenge_method: 'S256', state: 'st-1', resource: `${baseURL}/mcp` })}`;
	return { client_id, verifier, url };
}

/** The callback is a foreign site: answer it locally and hand back what the server put in the redirect. */
async function followCallback(page: Page, click: () => Promise<void>) {
	await page.route('https://claude.ai/**', (r) => r.fulfill({ body: 'callback' }));
	await click();
	await page.waitForURL(/claude\.ai\/api\/mcp\/auth_callback/);
	return new URL(page.url());
}

const mcp = (request: APIRequestContext, token: string) => request.post('/mcp', { headers: { authorization: `Bearer ${token}` }, data: { jsonrpc: '2.0', id: 1, method: 'tools/list' } });

test('connect_allow_use_revoke', async ({ page, request }, info) => {
	const baseURL = info.project.use.baseURL!;
	const u = await makeUser(page, uniq(`e2e-oauth-${info.project.name}@example.test`));
	const c = await register(request, baseURL);
	// Signed out: the consent page sends the user to sign in and comes back to the same request.
	await page.context().clearCookies();
	await page.goto(c.url);
	await expect(page).toHaveURL(/\/login\?next=/);
	await page.getByLabel('Email').fill(u.email);
	await page.getByLabel('Password').fill(u.password);
	await page.getByRole('button', { name: 'Sign in' }).click();
	await expect(page.getByRole('heading', { name: 'Connect Claude to CoinCraft' })).toBeVisible(HASH_WAIT);
	await expect(page.getByText(u.email)).toBeVisible();
	await expect(page.getByText('Registered automatically · claude.ai')).toBeVisible();
	await expect(page.getByRole('checkbox', { name: /^Read/ })).toBeDisabled();
	for (const name of [/^Entries/, /^Planning/, /^Delete/, /^Accounts/, /^Categories/]) await expect(page.getByRole('checkbox', { name })).not.toBeChecked();
	await page.getByRole('checkbox', { name: /^Entries/ }).check();
	const cb = await followCallback(page, () => page.getByRole('button', { name: 'Allow' }).click());
	expect(cb.searchParams.get('state')).toBe('st-1');
	expect(cb.searchParams.get('iss')).toBe(baseURL);
	const code = cb.searchParams.get('code')!;

	const tok = await request.post('/oauth/token', { form: { grant_type: 'authorization_code', client_id: c.client_id, code, redirect_uri: CALLBACK, code_verifier: c.verifier } });
	expect(tok.status()).toBe(200);
	const t = await tok.json();
	expect(t.scope).toBe('read entries:write');
	const list = await mcp(request, t.access_token);
	expect(list.status()).toBe(200);
	const tools = ((await list.json()).result.tools as { name: string }[]).map((x) => x.name);
	expect(tools).toContain('create_entry');
	expect(tools).not.toContain('delete_entry');
	const again = await request.post('/oauth/token', { form: { grant_type: 'authorization_code', client_id: c.client_id, code, redirect_uri: CALLBACK, code_verifier: c.verifier } });
	expect(again.status()).toBe(400);
	expect((await again.json()).error).toBe('invalid_grant');
	const refreshed = await request.post('/oauth/token', { form: { grant_type: 'refresh_token', client_id: c.client_id, refresh_token: t.refresh_token } });
	expect(refreshed.status()).toBe(200);

	// Settings lists it and revoking cuts the token off.
	await page.goto('/settings?tab=tokens');
	const card = page.getByRole('heading', { name: 'Connected apps' }).locator('xpath=ancestor::div[contains(@class,"rounded-xl")][1]');
	await expect(card.getByText('OAuth', { exact: true })).toBeVisible();
	await expect(card.getByText('Read, Entries')).toBeVisible();
	await page.getByRole('button', { name: 'Revoke access of Claude' }).click();
	await page.getByRole('dialog').getByRole('button', { name: 'Revoke access' }).click();
	await expect(card.getByText('No connected apps.')).toBeVisible();
	expect((await mcp(request, (await refreshed.json()).access_token)).status()).toBe(401);
	expect((await mcp(request, t.access_token)).status()).toBe(401);
});

test('connect_cancel_and_invalid_request', async ({ page, request }, info) => {
	const baseURL = info.project.use.baseURL!;
	await makeUser(page, uniq(`e2e-oauth-cancel-${info.project.name}@example.test`));
	const c = await register(request, baseURL);
	await page.goto(c.url);
	await expect(page.getByRole('heading', { name: 'Connect Claude to CoinCraft' })).toBeVisible();
	const cb = await followCallback(page, () => page.getByRole('button', { name: 'Cancel' }).click());
	expect(cb.searchParams.get('error')).toBe('access_denied');
	expect(cb.searchParams.get('state')).toBe('st-1');
	expect(cb.searchParams.has('code')).toBe(false);

	// A redirect the client never registered is an error page, never a redirect.
	await page.goto(c.url.replace(encodeURIComponent(CALLBACK), encodeURIComponent('https://evil.example/cb')));
	await expect(page.getByRole('alert')).toContainText('The request is not valid or has expired');
	await expect(page.getByRole('button', { name: 'Allow' })).toHaveCount(0);
	await expect(page).toHaveURL(/\/oauth\/authorize/);
});
