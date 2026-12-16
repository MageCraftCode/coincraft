/** One visible confirmation that outlives the sheet that raised it; the root layout renders it. */
export const toast = $state({ text: '' });
let timer: ReturnType<typeof setTimeout> | undefined;
export function showToast(text: string, ms = 10_000) {
	clearTimeout(timer);
	toast.text = text;
	timer = setTimeout(() => (toast.text = ''), ms);
}
