import { redirect } from '@sveltejs/kit';

// Legacy URL: entries are listed under Expenses now.
export const load = () => redirect(307, '/expenses');
