export type ApiObservationOutcome = 'success' | 'httpError' | 'transportError';

export type ApiObservation = {
	epoch: number;
	path: string;
	method: string;
	outcome: ApiObservationOutcome;
	status?: number;
};

let currentEpoch = 0;
const requestEpochs = new WeakMap<Request, number>();
const subscribers = new Set<(observation: ApiObservation) => void>();

export function setApiObservationEpoch(epoch: number) {
	currentEpoch = epoch;
}

export function trackApiRequest(request: Request) {
	requestEpochs.set(request, currentEpoch);
}

export function publishApiObservation(request: Request, outcome: ApiObservationOutcome, status?: number) {
	const observation: ApiObservation = {
		epoch: requestEpochs.get(request) ?? currentEpoch,
		path: new URL(request.url).pathname,
		method: request.method,
		outcome,
		...(status === undefined ? {} : { status })
	};
	for (const subscriber of subscribers) {
		try {
			subscriber(observation);
		} catch (error) {
			console.error('API observation subscriber failed', error);
		}
	}
}

export function subscribeApiObservations(subscriber: (observation: ApiObservation) => void) {
	subscribers.add(subscriber);
	return () => subscribers.delete(subscriber);
}
