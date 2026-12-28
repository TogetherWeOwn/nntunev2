export type SeekFetch = (
	url: string,
	init: { headers: Record<string, string>; signal: AbortSignal }
) => Promise<Response>;

export interface SeekResult {
	status: number;
	bytes: Uint8Array;
	generation: number;
}

export function buildRangeHeader(start: number, end?: number): string {
	if (!Number.isFinite(start) || !Number.isSafeInteger(Math.floor(start))) {
		throw new RangeError(`Invalid seek start: ${String(start)}`);
	}
	if (end !== undefined && (!Number.isFinite(end) || !Number.isSafeInteger(Math.floor(end)))) {
		throw new RangeError(`Invalid seek end: ${String(end)}`);
	}
	const safeStart = Math.max(0, Math.floor(start));
	if (end === undefined) return `bytes=${safeStart}-`;
	const safeEnd = Math.max(safeStart, Math.floor(end));
	return `bytes=${safeStart}-${safeEnd}`;
}

function parseContentRange(value: string | null): { start: number; end: number; total: number } | null {
	if (value === null) return null;
	const match = /^bytes (\d+)-(\d+)\/(\d+)$/.exec(value);
	if (!match) return null;
	const [, startText, endText, totalText] = match;
	const start = Number(startText);
	const end = Number(endText);
	const total = Number(totalText);
	if (!Number.isSafeInteger(start) || !Number.isSafeInteger(end) || !Number.isSafeInteger(total)) {
		return null;
	}
	if (start > end || end >= total) return null;
	return { start, end, total };
}

function abortError(): DOMException {
	return new DOMException('Seek superseded by a newer seek', 'AbortError');
}

function timeoutError(): DOMException {
	return new DOMException('Seek timed out before completion', 'TimeoutError');
}

function releaseRejectedBody(response: Response): void {
	try {
		void response.body?.cancel().catch(() => undefined);
	} catch {}
}

function raceSignalAbort<T>(read: Promise<T>, signal: AbortSignal): Promise<T> {
	let onAbort!: () => void;
	const gate = new Promise<never>((_resolve, reject) => {
		onAbort = () => reject(abortError());
		if (signal.aborted) onAbort();
		else signal.addEventListener('abort', onAbort, { once: true });
	});
	return Promise.race([gate, read]).finally(() => signal.removeEventListener('abort', onAbort));
}

async function readFiniteBody(
	response: Response,
	expectedLength: number,
	signal: AbortSignal,
	options: { exact: boolean; shortMessage: string; lengthMessage: string }
): Promise<Uint8Array> {
	if (signal.aborted) throw abortError();
	if (response.body === null) {
		const buffer = await raceSignalAbort(response.arrayBuffer(), signal);
		if (signal.aborted) throw abortError();
		if (buffer.byteLength < expectedLength) throw new Error(options.shortMessage);
		if (options.exact && buffer.byteLength !== expectedLength) {
			throw new Error(options.lengthMessage);
		}
		return new Uint8Array(buffer.slice(0, expectedLength));
	}

	const reader = response.body.getReader();
	const onAbort = () => {
		void reader.cancel().catch(() => undefined);
	};
	signal.addEventListener('abort', onAbort, { once: true });

	const parts: Uint8Array[] = [];
	let collected = 0;
	let overflow = false;
	let streamDone = false;
	try {
		while (collected < expectedLength) {
			const { done, value } = await raceSignalAbort(reader.read(), signal);
			if (signal.aborted) throw abortError();
			if (done) {
				streamDone = true;
				break;
			}
			if (value === undefined || value.byteLength === 0) continue;
			const remaining = expectedLength - collected;
			if (value.byteLength > remaining) overflow = true;
			parts.push(value.slice(0, remaining));
			collected += Math.min(value.byteLength, remaining);
		}
		if (signal.aborted) throw abortError();
		if (collected < expectedLength) throw new Error(options.shortMessage);
		if (options.exact) {
			if (overflow) throw new Error(options.lengthMessage);
			if (!streamDone) {
				for (;;) {
					const probe = await raceSignalAbort(reader.read(), signal);
					if (signal.aborted) throw abortError();
					if (probe.done) {
						streamDone = true;
						break;
					}
					if (probe.value !== undefined && probe.value.byteLength > 0) {
						throw new Error(options.lengthMessage);
					}
				}
			}
		}
		const bytes = new Uint8Array(expectedLength);
		let offset = 0;
		for (const part of parts) {
			bytes.set(part, offset);
			offset += part.byteLength;
		}
		return bytes;
	} finally {
		signal.removeEventListener('abort', onAbort);
		if (!streamDone && !signal.aborted) {
			void reader.cancel().catch(() => undefined);
		}
		try {
			reader.releaseLock();
		} catch {}
	}
}

async function readUnboundedBody(response: Response, signal: AbortSignal): Promise<Uint8Array> {
	if (signal.aborted) throw abortError();
	if (response.body === null) {
		const buffer = await raceSignalAbort(response.arrayBuffer(), signal);
		if (signal.aborted) throw abortError();
		return new Uint8Array(buffer);
	}

	const reader = response.body.getReader();
	const onAbort = () => {
		void reader.cancel().catch(() => undefined);
	};
	signal.addEventListener('abort', onAbort, { once: true });

	const parts: Uint8Array[] = [];
	let total = 0;
	let streamDone = false;
	try {
		for (;;) {
			const { done, value } = await raceSignalAbort(reader.read(), signal);
			if (signal.aborted) throw abortError();
			if (done) {
				streamDone = true;
				break;
			}
			if (value === undefined || value.byteLength === 0) continue;
			parts.push(value);
			total += value.byteLength;
		}
		const bytes = new Uint8Array(total);
		let offset = 0;
		for (const part of parts) {
			bytes.set(part, offset);
			offset += part.byteLength;
		}
		return bytes;
	} finally {
		signal.removeEventListener('abort', onAbort);
		if (!streamDone && !signal.aborted) {
			void reader.cancel().catch(() => undefined);
		}
		try {
			reader.releaseLock();
		} catch {}
	}
}

export class SeekController {
	private current: AbortController | null = null;
	private fetchFn: SeekFetch;
	readonly url: string;
	private deadlineMs?: number;

	generation = 0;
	aborted = 0;
	completed = 0;

	constructor(url: string, fetchFn?: SeekFetch, options?: { deadlineMs?: number }) {
		this.url = url;
		this.fetchFn =
			fetchFn ??
			((requestUrl, init) => fetch(requestUrl, init as RequestInit) as Promise<Response>);
		const deadlineMs = options?.deadlineMs;
		if (deadlineMs !== undefined) {
			if (!Number.isFinite(deadlineMs) || deadlineMs > 2_147_483_647) {
				throw new RangeError(`Invalid seek deadlineMs: ${String(deadlineMs)}`);
			}
			this.deadlineMs = Math.max(0, deadlineMs);
		}
	}

	get pending(): boolean {
		return this.current !== null;
	}

	async seek(start: number, end?: number): Promise<SeekResult> {
		const rangeHeader = buildRangeHeader(start, end);
		const controller = new AbortController();
		this.generation += 1;
		const generation = this.generation;
		this.replaceCurrent(controller);
		if (controller.signal.aborted) throw abortError();
		const requestedStart = Number(/^bytes=(\d+)-/.exec(rangeHeader)?.[1]);
		const requestedEndText = /-(\d+)$/.exec(rangeHeader)?.[1];
		const requestedEnd = requestedEndText === undefined ? undefined : Number(requestedEndText);
		let timeoutId: ReturnType<typeof setTimeout> | undefined;
		let timedOut = false;
		const deadlineMs = this.deadlineMs;
		if (deadlineMs !== undefined) {
			timeoutId = setTimeout(
				() => {
					if (controller.signal.aborted) return;
					timedOut = true;
					controller.abort();
				},
				Math.max(0, deadlineMs)
			);
		}
		const throwSupersededOrTimeout = (): never => {
			if (timedOut) throw timeoutError();
			throw abortError();
		};
		try {
			let response: Response;
			try {
				const headers = this.fetchFn(this.url, {
					headers: { range: rangeHeader },
					signal: controller.signal
				}).then((result) => {
					if (controller.signal.aborted) releaseRejectedBody(result);
					return result;
				});
				response = await raceSignalAbort(headers, controller.signal);
			} catch (error) {
				if (timedOut) throw timeoutError();
				throw error;
			}
			if (controller.signal.aborted) {
				releaseRejectedBody(response);
				throwSupersededOrTimeout();
			}

			if (response.status !== 206 && response.status !== 200) {
				releaseRejectedBody(response);
				if (timedOut) throw timeoutError();
				throw new Error(`Range request failed with HTTP ${response.status}`);
			}
			if (response.status === 206) {
				const range = parseContentRange(response.headers.get('content-range'));
				if (
					range === null ||
					range.start !== requestedStart ||
					(requestedEnd !== undefined && range.end !== Math.min(requestedEnd, range.total - 1)) ||
					(requestedEnd === undefined && range.end !== range.total - 1)
				) {
					releaseRejectedBody(response);
					if (timedOut) throw timeoutError();
					throw new Error('Range response does not satisfy the requested byte range');
				}
				const expectedLength = range.end - range.start + 1;
				let bytes: Uint8Array;
				try {
					bytes = await readFiniteBody(response, expectedLength, controller.signal, {
						exact: true,
						shortMessage: 'Range response body length does not match Content-Range',
						lengthMessage: 'Range response body length does not match Content-Range'
					});
				} catch (error) {
					if (timedOut) throw timeoutError();
					throw error;
				}
				if (controller.signal.aborted) throwSupersededOrTimeout();
				this.completed += 1;
				return { status: response.status, bytes, generation };
			}

			if (requestedStart !== 0) {
				releaseRejectedBody(response);
				if (timedOut) throw timeoutError();
				throw new Error('Server ignored a non-zero byte range');
			}
			if (requestedEnd !== undefined) {
				let bytes: Uint8Array;
				try {
					bytes = await readFiniteBody(response, requestedEnd + 1, controller.signal, {
						exact: false,
						shortMessage: 'Full response is shorter than the requested byte range',
						lengthMessage: 'Full response is shorter than the requested byte range'
					});
				} catch (error) {
					if (timedOut) throw timeoutError();
					throw error;
				}
				if (controller.signal.aborted) throwSupersededOrTimeout();
				this.completed += 1;
				return { status: response.status, bytes, generation };
			}
			let bytes: Uint8Array;
			try {
				bytes = await readUnboundedBody(response, controller.signal);
			} catch (error) {
				if (timedOut) throw timeoutError();
				throw error;
			}
			if (controller.signal.aborted) throwSupersededOrTimeout();
			this.completed += 1;
			return { status: response.status, bytes, generation };
		} finally {
			if (timeoutId !== undefined) clearTimeout(timeoutId);
			if (this.current === controller) {
				this.current = null;
			}
		}
	}

	abort(): void {
		this.replaceCurrent(null);
	}

	private replaceCurrent(next: AbortController | null): void {
		const previous = this.current;
		// Aborting the previous stream can synchronously start another seek.
		this.current = next;
		if (previous !== null) {
			this.aborted += 1;
			previous.abort();
		}
	}
}
