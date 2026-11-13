/** Shared bar scale of the day chart: the cap is the 90th percentile of the positive values, so one outlier cannot flatten the rest. */
export function dayScale(values: number[], height: number) {
	const v = values.filter((x) => x > 0).toSorted((a, b) => a - b);
	const cap = v.length ? v[Math.ceil(v.length * 0.9) - 1] : 1;
	return {
		cap,
		/** Pixel height: 0 for no amount, at least 6 px for any amount, full height at the cap. */
		size: (x: number) => (x > 0 ? Math.max(6, (Math.min(x, cap) / cap) * height) : 0),
		fade: (x: number) => 0.45 + 0.55 * (Math.min(Math.max(x, 0), cap) / cap),
		over: (x: number) => x > cap
	};
}

/**
 * x-axis of a chart of consecutive local days that may wrap a month end (a financial month from the 15th).
 * A phone shows a day number at the first column, at the month change and every 7th column after either (not
 * right before the change, where it would touch the new month's "1"); `tag` (short month name under the first
 * and the changing column) and `divider` appear only when the range spans two months.
 */
export function dayAxis(dates: string[], monthName: (date: string) => string) {
	const change = dates.map((d, i) => i > 0 && d.slice(0, 7) !== dates[i - 1].slice(0, 7));
	const spans = change.some(Boolean);
	let anchor = 0;
	return dates.map((date, i) => {
		if (change[i]) anchor = i;
		const soon = change.slice(i + 1, i + 4).some(Boolean);
		return {
			label: i === 0 || change[i] || ((i - anchor) % 7 === 0 && !soon),
			tag: spans && (i === 0 || change[i]) ? monthName(date) : null,
			divider: change[i]
		};
	});
}
