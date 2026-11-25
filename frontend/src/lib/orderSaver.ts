import { codeOf } from '#lib/api.ts';

/**
 * Saves run one at a time, in the order the user moved things, so a slow earlier save can never land
 * after a later one. Any failure shows its error and, once the queue is empty, `resync` reloads the
 * server's list (the optimistic one may be wrong by then); `resync` must drop its result when `isCurrent()` turns false,
 * i.e. the user moved something while the reload was in flight.
 */
export function orderSaver(put: (ids: string[]) => Promise<unknown>, resync: (isCurrent: () => boolean) => Promise<unknown>, fail: (code: string) => void) {
	let chain: Promise<void> = Promise.resolve(),
		pending = 0,
		failed = false,
		gen = 0;
	const save = (ids: string[]) => {
		pending++;
		gen++;
		chain = chain.then(async () => {
			try {
				await put(ids);
			} catch (err) {
				failed = true;
				fail(codeOf(err));
			}
			if (--pending === 0 && failed) {
				failed = false;
				const mine = gen;
				await resync(() => mine === gen).catch(() => {});
			}
		});
	};
	return Object.assign(save, { busy: () => pending > 0 });
}
