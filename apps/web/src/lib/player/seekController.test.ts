import { describe, expect, it, vi } from 'vitest';

import { SeekController,  type SeekFetch } from './seekController.js';

function rangeResponse(header = 'bytes=0-99'): Response {
	const match = /^bytes=(\d+)-(\d*)$/.exec(header);
	if (!match) throw new Error(`unexpected range ${header}`);
	const start = Number(match[1]);
	const total = 262_144;
	const end = match[2] === '' ? total - 1 : Number(match[2]);
	return new Response(new Uint8Array(end - start + 1), {
		status: 206,
		headers: { 'content-range': `bytes ${start}-${end}/${total}` }
	});
}

/** A fetch that hangs until its signal aborts, then rejects like fetch does. */
function hangingFetch(): SeekFetch {
	return (_url, { signal }) =>
		new Promise<Response>((_resolve, reject) => {
			signal.addEventListener('abort', () => {
				reject(new DOMException('The operation was aborted.', 'AbortError'));
			});
		});
}

describe('SeekController', () => {
	it('sends the Range header for a seek', async () => {
		const seen: Array<Record<string, string>> = [];
		const fetchFn: SeekFetch = async (_url, { headers }) => {
			seen.push(headers);
			return rangeResponse(headers.range);
		};
		const spy = vi.fn(fetchFn);
		const controller = new SeekController('https://audio.example/track', spy);

		const result = await controller.seek(0, 99);

		expect(result.status).toBe(206);
		expect(result.bytes).toHaveLength(100);
		expect(spy).toHaveBeenCalledOnce();
		expect(seen[0]).toEqual({ range: 'bytes=0-99' });
		expect(controller.completed).toBe(1);
		expect(controller.pending).toBe(false);
	});

	it('aborts the in-flight seek when a new seek starts', async () => {
		const fetchFn = vi.fn(hangingFetch());
		const controller = new SeekController('https://audio.example/track', fetchFn);

		const first = controller.seek(0, 99);
		const second = controller.seek(200, 299);
		void second.catch(() => {});
		await expect(first).rejects.toMatchObject({ name: 'AbortError' });

		expect(controller.aborted).toBe(1);
		expect(controller.generation).toBe(2);
		controller.abort();
		await expect(second).rejects.toMatchObject({ name: 'AbortError' });
	});

	it('rejects a partial response that does not describe the requested range', async () => {
		const controller = new SeekController(
			'https://audio.example/track',
			async () =>
				new Response(new Uint8Array([1, 2, 3]), {
					status: 206,
					headers: { 'content-range': 'bytes 0-2/1000' }
				})
		);

		await expect(controller.seek(200, 299)).rejects.toThrow();
		expect(controller.completed).toBe(0);
	});

	it('rejects a partial response whose end disagrees with the requested range', async () => {
		const controller = new SeekController(
			'https://audio.example/track',
			async () =>
				new Response(new Uint8Array(51), {
					status: 206,
					headers: { 'content-range': 'bytes 200-250/1000' }
				})
		);

		await expect(controller.seek(200, 299)).rejects.toThrow(
			'Range response does not satisfy the requested byte range'
		);
		expect(controller.completed).toBe(0);
	});
});
