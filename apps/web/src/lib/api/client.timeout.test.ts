import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { ApiClient, ApiError } from './client.js';

const STILL_PENDING_MS = 1_000;
const DEADLINE_CAP_MS = 600_000;

function jsonResponse(body: unknown, status = 200): Response {
	return new Response(JSON.stringify(body), {
		status,
		headers: { 'content-type': 'application/json' }
	});
}

interface Tracked {
	settled: boolean;
	failure: unknown;
	value: unknown;
}

function track(promise: Promise<unknown>): Tracked {
	const tracked: Tracked = { settled: false, failure: undefined, value: undefined };
	void promise.then(
		(value) => {
			tracked.settled = true;
			tracked.value = value;
		},
		(error: unknown) => {
			tracked.settled = true;
			tracked.failure = error;
		}
	);
	return tracked;
}

function neverResolvingFetch(signals: (AbortSignal | undefined)[]) {
	return vi.fn((_url: unknown, init?: RequestInit) => {
		const signal = init?.signal ?? undefined;
		signals.push(signal);
		return new Promise<Response>((_resolve, reject) => {
			if (signal?.aborted) {
				reject(signal.reason);
				return;
			}
			signal?.addEventListener('abort', () => reject(signal.reason), { once: true });
		});
	}) as unknown as typeof fetch;
}

function expectDeadlineApiError(failure: unknown): void {
	expect(failure).toBeInstanceOf(ApiError);
	const error = failure as ApiError;
	expect(error.name).toBe('ApiError');
	expect(error.retryable).toBe(true);
	expect(error.paywall).toBeNull();
	expect(typeof error.code).toBe('string');
	expect(error.code.length).toBeGreaterThan(0);
	expect(error.code).not.toBe('plan_limit_exceeded');
	expect(error.code).not.toBe('rate_limited');
	expect(error.code).not.toBe('unauthorized');
	expect(error.message).toMatch(/timed out|timeout|deadline/i);
}

describe('ApiClient request deadline', () => {
	beforeEach(() => {
		vi.useFakeTimers();
	});

	afterEach(() => {
		vi.useRealTimers();
	});

	it('aborts a never-resolving GET after the deadline and surfaces a typed ApiError', async () => {
		const signals: (AbortSignal | undefined)[] = [];
		const fetchFn = neverResolvingFetch(signals);
		const client = new ApiClient({ baseUrl: 'https://api.example.com', fetchFn });

		const tracked = track(client.get('/v1/session/me'));

		await vi.advanceTimersByTimeAsync(STILL_PENDING_MS);
		expect(tracked.settled).toBe(false);

		await vi.advanceTimersByTimeAsync(DEADLINE_CAP_MS);
		expect(tracked.settled).toBe(true);
		expectDeadlineApiError(tracked.failure);

		expect(fetchFn).toHaveBeenCalledTimes(1);
		expect(signals[0]).toBeInstanceOf(AbortSignal);
		expect(signals[0]?.aborted).toBe(true);

		await vi.advanceTimersByTimeAsync(DEADLINE_CAP_MS);
		expect(fetchFn).toHaveBeenCalledTimes(1);
	});

	it.each([
		{ read: 'session', status: 200, expected: 504 },
		...['summary', 'history'].flatMap((read) => [401, 403, 404, 409, 500].map((status) => ({
			read, status, expected: status === 500 ? 504 : status
		})))
	])('$read reports $expected when the $status response body stalls', async ({ read, status, expected }) => {
		const signals: (AbortSignal | undefined)[] = [];
		const fetchFn = vi.fn((_url: unknown, init?: RequestInit) => {
			const signal = init?.signal ?? undefined;
			signals.push(signal);
			const response = {
				ok: status === 200,
				status,
				headers: new Headers({ 'content-type': 'application/json' }),
				json: () =>
					new Promise<unknown>((_resolve, reject) => {
						if (signal?.aborted) {
							reject(signal.reason);
							return;
						}
						signal?.addEventListener('abort', () => reject(signal.reason), { once: true });
					})
			} as unknown as Response;
			return Promise.resolve(response);
		}) as unknown as typeof fetch;
		const client = new ApiClient({ baseUrl: 'https://api.example.com', fetchFn });
		const signal = new AbortController().signal;
		const tracked = track(read === 'history' ? client.readMemberInviteHistory('next', signal)
			: read === 'summary' ? client.readMemberInvites(signal) : client.get('/v1/session/me'));

		await vi.advanceTimersByTimeAsync(STILL_PENDING_MS);
		expect(tracked.settled).toBe(false);

		await vi.advanceTimersByTimeAsync(DEADLINE_CAP_MS);
		expect(tracked.settled).toBe(true);
		if (expected === 504) expectDeadlineApiError(tracked.failure);
		else {
			expect(tracked.failure).toBeInstanceOf(ApiError);
			expect(tracked.failure).toMatchObject({ status: expected, retryable: false, paywall: null });
		}
		expect(signals[0]?.aborted).toBe(true);
		expect(fetchFn).toHaveBeenCalledTimes(1);
	});

	it.each([401, 403, 404, 409])('settles an admin invite-tree %i at once, without its stalled body', async (status) => {
		const stalled = new ReadableStream<Uint8Array>();
		const fetchFn = vi.fn(async () => new Response(stalled, { status })) as unknown as typeof fetch;
		const client = new ApiClient({ baseUrl: 'https://api.example.com', fetchFn });
		const tracked = track(client.readAdminInviteTree('u1', null, new AbortController().signal));

		await vi.advanceTimersByTimeAsync(0);
		expect(tracked.settled).toBe(true);
		expect(tracked.failure).toMatchObject({ status, retryable: false, paywall: null });
		expect(fetchFn).toHaveBeenCalledTimes(1);
	});

	it('lets the next request on the same client succeed after a deadline abort', async () => {
		const signals: (AbortSignal | undefined)[] = [];
		let hang = true;
		const fetchFn = vi.fn((_url: unknown, init?: RequestInit) => {
			const signal = init?.signal ?? undefined;
			signals.push(signal);
			if (!hang) return Promise.resolve(jsonResponse({ ok: true }));
			return new Promise<Response>((_resolve, reject) => {
				signal?.addEventListener('abort', () => reject(signal.reason), { once: true });
			});
		}) as unknown as typeof fetch;
		const client = new ApiClient({ baseUrl: 'https://api.example.com', fetchFn });

		const tracked = track(client.get('/v1/session/me'));
		await vi.advanceTimersByTimeAsync(DEADLINE_CAP_MS);
		expect(tracked.settled).toBe(true);
		expectDeadlineApiError(tracked.failure);

		hang = false;
		await expect(client.get('/health')).resolves.toEqual({ ok: true });
		expect(fetchFn).toHaveBeenCalledTimes(2);
	});
});
