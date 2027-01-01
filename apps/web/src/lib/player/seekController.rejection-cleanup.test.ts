import { describe, expect, it, vi } from 'vitest';

import { SeekController, type SeekFetch, type SeekResult } from './seekController.js';

const CHUNK = 64;
const MAX_BOUNDED_BYTES = 8 * CHUNK;
const BODY_TOTAL = 12_800;

function patternBytes(length: number, offset = 0): Uint8Array<ArrayBuffer> {
	return Uint8Array.from({ length }, (_, i) => (offset + i) % 251);
}

function uniformChunks(bytes: Uint8Array, size = CHUNK): Uint8Array[] {
	const chunks: Uint8Array[] = [];
	for (let at = 0; at < bytes.length; at += size) chunks.push(bytes.slice(at, at + size));
	return chunks;
}

interface CountedBody {
	stream: ReadableStream<Uint8Array>;
	pulls: number;
	cancels: number;
	enqueuedBytes: number;
}

function countedBody(
	chunks: Uint8Array[],
	opts: { cancelBehavior?: 'reject' | 'throw' } = {}
): CountedBody {
	let index = 0;
	const body: CountedBody = {
		pulls: 0,
		cancels: 0,
		enqueuedBytes: 0,
		stream: undefined as unknown as ReadableStream<Uint8Array>
	};
	body.stream = new ReadableStream<Uint8Array>({
		pull(controller) {
			body.pulls += 1;
			if (index >= chunks.length) {
				controller.close();
				return;
			}
			const chunk = chunks[index];
			index += 1;
			body.enqueuedBytes += chunk.byteLength;
			controller.enqueue(chunk);
		},
		cancel() {
			body.cancels += 1;
			if (opts.cancelBehavior === 'reject') {
				return Promise.reject(new Error('synthetic body cancel failure'));
			}
			if (opts.cancelBehavior === 'throw') {
				throw new Error('synthetic body cancel failure');
			}
			return undefined;
		}
	});
	return body;
}

function largeBody(opts: { cancelBehavior?: 'reject' | 'throw' } = {}): CountedBody {
	return countedBody(uniformChunks(patternBytes(BODY_TOTAL)), opts);
}

function validRangeResponse(start: number, end?: number): Response {
	const total = 262_144;
	const last = end === undefined ? total - 1 : end;
	return new Response(patternBytes(last - start + 1, start), {
		status: 206,
		headers: { 'content-range': `bytes ${start}-${last}/${total}` }
	});
}

async function expectReleased(body: CountedBody, signal: AbortSignal): Promise<void> {
	await vi.waitFor(
		() => {
			expect(
				body.cancels >= 1 || signal.aborted,
				`expected discarded body to be released (cancels=${body.cancels}, signal.aborted=${signal.aborted})`
			).toBe(true);
		},
		{ timeout: 1_000, interval: 10 }
	);
}

interface RejectionCase {
	name: string;
	seekArgs: [number, number?];
	makeResponse: (body: CountedBody) => Response;
	errorPattern: RegExp;
}

const rejectionCases: RejectionCase[] = [
	{
		name: 'HTTP 500 failure',
		seekArgs: [0, 99],
		makeResponse: (body) => new Response(body.stream, { status: 500 }),
		errorPattern: /HTTP 500/
	},
	{
		name: 'HTTP 416 failure',
		seekArgs: [200, 299],
		makeResponse: (body) => new Response(body.stream, { status: 416 }),
		errorPattern: /HTTP 416/
	},
	{
		name: '206 with a missing Content-Range',
		seekArgs: [10, 109],
		makeResponse: (body) => new Response(body.stream, { status: 206 }),
		errorPattern: /does not satisfy/
	},
	{
		name: '206 whose Content-Range starts at the wrong byte',
		seekArgs: [200, 299],
		makeResponse: (body) =>
			new Response(body.stream, {
				status: 206,
				headers: { 'content-range': 'bytes 0-99/1000' }
			}),
		errorPattern: /does not satisfy/
	},
	{
		name: 'finite 206 whose Content-Range ends at the wrong byte',
		seekArgs: [10, 109],
		makeResponse: (body) =>
			new Response(body.stream, {
				status: 206,
				headers: { 'content-range': 'bytes 10-99/1000' }
			}),
		errorPattern: /does not satisfy/
	},
	{
		name: 'open-ended 206 whose Content-Range does not reach the end of the representation',
		seekArgs: [10],
		makeResponse: (body) =>
			new Response(body.stream, {
				status: 206,
				headers: { 'content-range': 'bytes 10-99/1000' }
			}),
		errorPattern: /does not satisfy/
	},
	{
		name: 'HTTP 200 answering a finite non-zero range',
		seekArgs: [200, 299],
		makeResponse: (body) => new Response(body.stream, { status: 200 }),
		errorPattern: /non-zero byte range/
	},
	{
		name: 'HTTP 200 answering an open-ended non-zero range',
		seekArgs: [200],
		makeResponse: (body) => new Response(body.stream, { status: 200 }),
		errorPattern: /non-zero byte range/
	}
];

describe('SeekController rejected-response cleanup', () => {
	it.each([
		{ name: 'open-ended 200', end: undefined, delayDone: false },
		{ name: 'finite 206', end: 0, delayDone: false },
		{ name: '206 end-of-stream check', end: 0, delayDone: true }
	])('times out before a delayed read returns for $name', async ({ end, delayDone }) => {
		const response = end === undefined ? new Response(patternBytes(1)) : validRangeResponse(0, end);
		const body = response.body!;
		const reader = body.getReader();
		const read = reader.read.bind(reader);
		const started = Promise.withResolvers<void>();
		const release = Promise.withResolvers<void>();
		reader.read = async () => {
			const chunk = await read();
			if (chunk.done === delayDone) {
				started.resolve();
				await release.promise;
			}
			return chunk;
		};
		vi.spyOn(body, 'getReader').mockReturnValue(reader);
		const controller = new SeekController('https://audio.example/track', async () => response, {
			deadlineMs: 10
		});

		vi.useFakeTimers();
		try {
			const result = controller.seek(0, end).catch((error: DOMException) => error.name);
			await started.promise;
			await vi.advanceTimersByTimeAsync(10);
			expect(await Promise.race([result, 'pending'])).toBe('TimeoutError');
			expect(controller.pending).toBe(false);
			expect(controller.completed).toBe(0);
			expect(body.locked).toBe(false);
		} finally {
			release.resolve();
			vi.useRealTimers();
		}
	});

	it.each(['abort', 'replacement'])(
		'keeps the newest seek when %s starts another seek during stream cancellation',
		async (mode) => {
			const reading = Promise.withResolvers<void>();
			let nested!: Promise<SeekResult>;
			const stream = new ReadableStream<Uint8Array>(
				{
					pull() {
						reading.resolve();
					},
					cancel() {
						nested = controller.seek(2, 2);
					}
				},
				{ highWaterMark: 0 }
			);
			const controller = new SeekController('https://audio.example/track', async (_, { headers }) => {
				if (headers.range === 'bytes=0-') return new Response(stream);
				return headers.range === 'bytes=2-2' ? validRangeResponse(2, 2) : validRangeResponse(3, 3);
			});

			const first = controller.seek(0);
			await reading.promise;
			if (mode === 'abort') controller.abort();
			const other = controller.seek(3, 3);
			const [older, latest] = mode === 'abort' ? [nested, other] : [other, nested];

			await expect(first).rejects.toMatchObject({ name: 'AbortError' });
			await expect(older).rejects.toMatchObject({ name: 'AbortError' });
			const result = await latest;
			expect(result.generation).toBe(3);
			expect(result.bytes).toEqual(patternBytes(1, mode === 'abort' ? 3 : 2));
			expect(controller.aborted).toBe(2);
			expect(controller.completed).toBe(1);
			expect(controller.pending).toBe(false);
		}
	);

	it.each(rejectionCases)(
		'releases the unused body of a rejected response: $name',
		async ({ seekArgs, makeResponse, errorPattern }) => {
			const body = largeBody();
			const response = makeResponse(body);
			const arrayBufferSpy = vi.spyOn(response, 'arrayBuffer');
			let handler: SeekFetch = async () => response;
			const signals: AbortSignal[] = [];
			const controller = new SeekController('https://audio.example/track', (url, init) => {
				signals.push(init.signal);
				return handler(url, init);
			});

			await expect(controller.seek(...seekArgs)).rejects.toThrow(errorPattern);

			expect(controller.completed).toBe(0);
			expect(controller.pending).toBe(false);
			expect(arrayBufferSpy).not.toHaveBeenCalled();
			expect(body.enqueuedBytes).toBeLessThanOrEqual(MAX_BOUNDED_BYTES);
			expect(body.enqueuedBytes).toBeLessThan(BODY_TOTAL);
			await expectReleased(body, signals[0]);
			expect(body.stream.locked).toBe(false);

			handler = async () => validRangeResponse(...seekArgs);
			const after = await controller.seek(...seekArgs);
			expect(after.status).toBe(206);
			expect(controller.completed).toBe(1);
			expect(controller.pending).toBe(false);
		}
	);

	it('releases a response that arrives only after its seek was superseded', async () => {
		const lateBody = largeBody();
		let resolveLateFetch: (response: Response) => void = () => {};
		const lateFetch = new Promise<Response>((resolve) => {
			resolveLateFetch = resolve;
		});
		let calls = 0;
		const fetchFn: SeekFetch = () => {
			calls += 1;
			if (calls === 1) return lateFetch;
			return Promise.resolve(validRangeResponse(200, 299));
		};
		const controller = new SeekController('https://audio.example/track', fetchFn);

		const first = controller.seek(0, 99);
		void first.catch(() => {});
		const second = await controller.seek(200, 299);
		expect(second.bytes).toEqual(patternBytes(100, 200));
		expect(controller.aborted).toBe(1);
		expect(controller.completed).toBe(1);

		resolveLateFetch(
			new Response(lateBody.stream, {
				status: 206,
				headers: { 'content-range': 'bytes 0-99/1000' }
			})
		);
		await expect(first).rejects.toMatchObject({ name: 'AbortError' });

		await vi.waitFor(() => expect(lateBody.cancels).toBeGreaterThanOrEqual(1), {
			timeout: 1_000,
			interval: 10
		});
		expect(lateBody.enqueuedBytes).toBeLessThanOrEqual(MAX_BOUNDED_BYTES);
		expect(lateBody.stream.locked).toBe(false);
		expect(controller.completed).toBe(1);
		expect(controller.generation).toBe(2);
		expect(controller.pending).toBe(false);

		const after = await controller.seek(200, 299);
		expect(after.bytes).toEqual(patternBytes(100, 200));
		expect(controller.completed).toBe(2);
	});

	it.each([
		{ name: 'rejects', cancelBehavior: 'reject' as const },
		{ name: 'throws', cancelBehavior: 'throw' as const }
	])(
		'a body cancel that $name does not replace the original response error',
		async ({ cancelBehavior }) => {
			const body = largeBody({ cancelBehavior });
			let handler: SeekFetch = async () => new Response(body.stream, { status: 500 });
			const signals: AbortSignal[] = [];
			const controller = new SeekController('https://audio.example/track', (url, init) => {
				signals.push(init.signal);
				return handler(url, init);
			});

			await expect(controller.seek(0, 99)).rejects.toThrow(/HTTP 500/);
			await expectReleased(body, signals[0]);
			await new Promise<void>((resolve) => {
				setTimeout(resolve, 0);
			});
			expect(controller.completed).toBe(0);
			expect(controller.pending).toBe(false);
			expect(body.stream.locked).toBe(false);

			handler = async () => validRangeResponse(0, 99);
			const after = await controller.seek(0, 99);
			expect(after.bytes).toEqual(patternBytes(100));
			expect(controller.completed).toBe(1);
		}
	);

	it('preserves an accepted finite 206: full body used, no cancellation of a cleanly ended body', async () => {
		const expected = patternBytes(100, 10);
		const body = countedBody(uniformChunks(expected, 30));
		const controller = new SeekController(
			'https://audio.example/track',
			async () =>
				new Response(body.stream, {
					status: 206,
					headers: { 'content-range': 'bytes 10-109/1000' }
				})
		);

		const result = await controller.seek(10, 109);

		expect(result.status).toBe(206);
		expect(result.bytes).toEqual(expected);
		expect(controller.completed).toBe(1);
		expect(body.enqueuedBytes).toBe(100);
		expect(body.cancels).toBe(0);
	});

	it('preserves an accepted open-ended 206 consuming the full validated body', async () => {
		const expected = patternBytes(100, 10);
		const body = countedBody(uniformChunks(expected, 60));
		const controller = new SeekController(
			'https://audio.example/track',
			async () =>
				new Response(body.stream, {
					status: 206,
					headers: { 'content-range': 'bytes 10-109/110' }
				})
		);

		const result = await controller.seek(10);

		expect(result.status).toBe(206);
		expect(result.bytes).toEqual(expected);
		expect(controller.completed).toBe(1);
		expect(body.enqueuedBytes).toBe(100);
	});

	it('preserves an accepted finite HTTP 200 from byte zero', async () => {
		const body = countedBody(uniformChunks(patternBytes(100), 30));
		const controller = new SeekController(
			'https://audio.example/track',
			async () => new Response(body.stream, { status: 200 })
		);

		const result = await controller.seek(0, 99);

		expect(result.status).toBe(200);
		expect(result.bytes).toEqual(patternBytes(100));
		expect(controller.completed).toBe(1);
	});
});
