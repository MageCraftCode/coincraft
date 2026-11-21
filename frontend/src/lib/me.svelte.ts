/** The signed-in user's profile, filled by the root layout from `GET /me`. */
export const me = $state({ id: '', email: '', display_name: '', loaded: false, timezone: 'America/Costa_Rica', monthStartDay: 1 });
