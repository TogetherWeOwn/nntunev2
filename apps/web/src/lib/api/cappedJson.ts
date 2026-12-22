export const MAX_JSON_BODY_BYTES = 1_048_576;
const MAX_JSON_DEPTH = 128;

export class JsonBodyTooLargeError extends Error {
	constructor(sizeHint = MAX_JSON_BODY_BYTES) {
		super(`response body exceeds ${sizeHint} byte limit`);
		this.name = 'JsonBodyTooLargeError';
	}
}

export function isJsonBodyTooLarge(error: unknown): error is JsonBodyTooLargeError {
	return error instanceof JsonBodyTooLargeError;
}

export async function readCappedJson(response: Response, signal?: AbortSignal): Promise<unknown> {
	signal?.throwIfAborted();
	const stream = response.body;
	if (stream === undefined) return await response.json();
	if (!stream || typeof stream.getReader !== 'function') throw new SyntaxError('missing JSON body stream');

	const reader = stream.getReader();
	const cancel = () => { void reader.cancel().catch(() => undefined); };
	signal?.addEventListener('abort', cancel, { once: true });
	let buffer = new Uint8Array(0);
	let totalBytes = 0;
	try {
		for (;;) {
			const { done, value } = await reader.read();
			signal?.throwIfAborted();
			if (done) break;
			if (!(value instanceof Uint8Array)) {
				cancel();
				throw new SyntaxError('invalid JSON body chunk');
			}
			const nextSize = totalBytes + value.byteLength;
			if (nextSize > MAX_JSON_BODY_BYTES) {
				// An underlying source can stall its cancellation promise.
				cancel();
				throw new JsonBodyTooLargeError();
			}
			if (nextSize > buffer.length) {
				const capacity = Math.min(MAX_JSON_BODY_BYTES, Math.max(nextSize, buffer.length * 2, 4096));
				const grown = new Uint8Array(capacity);
				grown.set(buffer);
				buffer = grown;
			}
			buffer.set(value, totalBytes);
			totalBytes = nextSize;
		}
	} finally {
		signal?.removeEventListener('abort', cancel);
		reader.releaseLock();
	}

	let text: string;
	try {
		text = new TextDecoder('utf-8', { fatal: true }).decode(buffer.subarray(0, totalBytes));
	} catch {
		throw new SyntaxError('invalid JSON body encoding');
	}
	let depth = 0;
	let inString = false;
	for (let index = 0; index < text.length; index++) {
		const char = text[index];
		if (inString && char === '\\') index++;
		else if (char === '"') inString = !inString;
		else if (!inString && (char === '{' || char === '[')) {
			if (++depth > MAX_JSON_DEPTH) throw new SyntaxError('JSON body nesting limit exceeded');
		} else if (!inString && (char === '}' || char === ']')) depth--;
	}
	return JSON.parse(text);
}
