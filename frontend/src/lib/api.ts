// Every API call goes through `client`, typed from the OpenAPI spec (`pnpm gen:api`).
import createClient, { type Middleware } from 'openapi-fetch';
import { goto } from '$app/navigation';
import { publishApiObservation, trackApiRequest } from './api-observations.ts';
import type { components, paths } from './api/schema';

export type Schemas = components['schemas'];

export class ApiError extends Error {
	constructor(
		public status: number,
		public code: string
	) {
		super(code);
	}
}

/** Non-OK answers throw `ApiError`, so callers only ever see `data`. */
const errors = (deferProfileReadRedirects = false): Middleware => ({
	onRequest({ request }) {
		trackApiRequest(request);
	},
	async onResponse({ request, response }) {
		const healthProbe = request.method === 'GET' && new URL(request.url).pathname === '/api/health';
		if (!healthProbe || !response.ok) publishApiObservation(request, response.ok ? 'success' : 'httpError', response.status);
		if (response.ok) return;
		// Error bodies are {code, message}; an empty or non-JSON body (proxy page, dropped
		// connection) must still end up as a known code.
		const data = (await response.json().catch(() => null)) as { code?: unknown } | null;
		// A 401 without our JSON (e.g. a proxy's own page) counts as a dead session.
		const fallback = response.status === 401 ? 'unauthorized' : response.status === 413 ? 'payload_too_large' : response.status === 415 ? 'unsupported_type' : 'internal';
		const code = typeof data?.code === 'string' ? data.code : fallback;
		const profileRead = deferProfileReadRedirects && request.method === 'GET' && new URL(request.url).pathname === '/api/me';
		// Health is public: a proxy rejection says nothing about the signed-in session.
		const deferRedirect = profileRead || (request.method === 'GET' && new URL(request.url).pathname === '/api/health');
		// Only a dead session (`unauthorized`) leaves the page; a 401 `invalid_credentials`
		// for a mistyped password must stay so the user sees the error.
		if (!deferRedirect && response.status === 401 && code === 'unauthorized' && !new URL(request.url).pathname.startsWith('/api/auth/')) await goto(location.pathname.startsWith('/oauth/') ? `/login?next=${encodeURIComponent(location.pathname + location.search)}` : '/login');
		// The instance requires two-factor and this user has none: every other call is refused until it is set up.
		if (!deferRedirect && response.status === 403 && code === 'totp_required_by_policy' && !location.pathname.startsWith('/setup-2fa')) await goto('/setup-2fa');
		throw new ApiError(response.status, code);
	},
	onError({ request, error }) {
		if (error instanceof Error && error.name === 'AbortError') return;
		publishApiObservation(request, 'transportError');
	}
});

export const client = createClient<paths>({ baseUrl: '/api', credentials: 'same-origin' });
client.use(errors());

const shellProfileClient = createClient<paths>({ baseUrl: '/api', credentials: 'same-origin' });
shellProfileClient.use(errors(true));

/** Shell profile bootstrap defers auth redirects until its session epoch is checked. */
export function readShellProfile(signal: AbortSignal) {
	return shellProfileClient.GET('/me', { signal });
}

/** The data of a call; a failed call has already thrown `ApiError`. */
export async function ok<T>(call: Promise<{ data?: T }>): Promise<T> {
	return (await call).data as T;
}

/** Error code of anything a call can throw (network errors included). */
export const codeOf = (err: unknown) => (err instanceof ApiError ? err.code : 'internal');
