/** Tracks which one action of a component is running, so only its button shows the coin (see Busy.svelte). */
export function busyKey() {
	let key = $state('');
	return {
		is: (k: string) => key === k,
		async run<T>(k: string, f: () => Promise<T>): Promise<T> {
			key = k;
			try {
				return await f();
			} finally {
				key = '';
			}
		}
	};
}
