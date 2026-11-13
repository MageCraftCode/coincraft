import { execFileSync } from 'node:child_process';
import { totp, ADMIN } from './helpers';

// Creates the e2e admin once (idempotent) in the dev DB.
export default function globalSetup() {
	// RFC 6238 appendix B vector, so a broken helper fails loudly instead of as a flaky login.
	if (totp('GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ', 59_000) !== '287082') throw new Error('totp helper is wrong');
	// Repeated local runs must not trip the login throttle (wrong-password test fails on purpose),
	// nor pile up the users, invites and admin sessions earlier runs created (sessions, tokens,
	// secrets of deleted users cascade).
	const sql = `BEGIN;
DELETE FROM login_throttle;
-- a policy run that died halfway must not lock every other spec out
UPDATE instance_setting SET require_2fa = false;
DELETE FROM session WHERE user_id = (SELECT id FROM app_user WHERE email = '${ADMIN}');
DELETE FROM app_user WHERE email LIKE 'e2e-%@example.test' AND email <> '${ADMIN}';
DELETE FROM invite WHERE created_by = (SELECT id FROM app_user WHERE email = '${ADMIN}')
  AND (used_at IS NOT NULL OR expires_at < now());
-- the Asistente IA e2e leaves its fake endpoint and the patterns of the fake banks behind (shared ones outlive their user)
DELETE FROM llm_endpoint WHERE base_url LIKE 'http://127.0.0.1:18098%';
DELETE FROM bank_pattern WHERE domain IN ('bncr.fi.cr', 'bancobcr.com', 'bancopopular.fi.cr');
COMMIT;`;
	execFileSync('docker', ['compose', '-f', '../compose.dev.yml', 'exec', '-T', 'db', 'psql', '-v', 'ON_ERROR_STOP=1', '-U', 'coincraft', '-d', 'coincraft', '-c', sql], { stdio: 'inherit' });
	const pw = process.env.E2E_ADMIN_PASSWORD;
	if (!pw) throw new Error('E2E_ADMIN_PASSWORD missing — run `just setup` and use `just e2e`');
	execFileSync('cargo', ['run', '-q', '--bin', 'coincraft-cli', '--', 'create-admin', '--email', ADMIN, '--if-missing'], { cwd: '../backend', input: `${pw}\n`, stdio: ['pipe', 'inherit', 'inherit'] });
}
