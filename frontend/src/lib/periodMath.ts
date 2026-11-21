// Financial-month math (twin of backend `period.rs`; startDay 1..=28). Plain TS so e2e can check it against the API.
const pad = (n: number) => String(n).padStart(2, '0');
const shiftLabel = (label: string, n: number) => new Date(Date.UTC(+label.slice(0, 4), +label.slice(5, 7) - 1 + n, 1)).toISOString().slice(0, 7);

/** First day of the period named `label` (`YYYY-MM`). */
export const periodStart = (label: string, startDay: number): string => `${label}-${pad(startDay)}`;

/** The period (`YYYY-MM`) holding the local date `date`. */
export const labelOf = (date: string, startDay: number): string => (Number(date.slice(8, 10)) >= startDay ? date.slice(0, 7) : shiftLabel(date.slice(0, 7), -1));

/** Financial month labels for the current period and its two predecessors. */
export const rollingLabels = (localDate: string, startDay: number): string[] => {
	const current = labelOf(localDate, startDay);
	return [-2, -1, 0].map((delta) => shiftLabel(current, delta));
};

/** Local dates of the period named `label`, `to` exclusive. */
export const periodBounds = (label: string, startDay: number): { from: string; to: string } => ({ from: periodStart(label, startDay), to: periodStart(shiftLabel(label, 1), startDay) });
