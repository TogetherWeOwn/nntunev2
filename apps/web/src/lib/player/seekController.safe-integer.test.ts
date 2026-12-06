import { describe, expect, it, vi } from 'vitest';

import { SeekController, type SeekFetch } from './seekController.js';

const UNSAFE = Number.MAX_SAFE_INTEGER + 1;

/** A fetch that hangs until its signal aborts, then rejects like fetch does. */
function hangingFetch(): SeekFetch {
	return (_url, { signal }) =>
		new Promise<Response>((_resolve, reject) => {
			signal.addEventListener('abort', () => {
				reject(new DOMException('The operation was aborted.', 'AbortError'));
			});
		});
}

describe('SeekController safe-integer rejection', () => {
	it('a rejected unsafe-integer call does not abort an in-flight seek', async () => {
		const fetchFn = vi.fn(hangingFetch());
		const controller = new SeekController('https://audio.example/track', fetchFn);

		const first = controller.seek(0, 99);
		void first.catch(() => {});
		await expect(controller.seek(UNSAFE)).rejects.toThrow(RangeError);

		expect(fetchFn).toHaveBeenCalledTimes(1);
		expect(controller.aborted).toBe(0);
		expect(controller.generation).toBe(1);
		expect(controller.pending).toBe(true);

		controller.abort();
		await expect(first).rejects.toMatchObject({ name: 'AbortError' });
	});
});
