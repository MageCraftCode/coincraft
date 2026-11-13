import { redirect } from '@sveltejs/kit';

// The account list lives in Settings now.
export const load = () => redirect(307, '/settings?tab=accounts');
