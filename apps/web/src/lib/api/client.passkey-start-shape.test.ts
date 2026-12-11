import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { ApiClient, ApiError } from './client.js';

const BODY_SENTINEL = 'PASSKEY-START-SHAPE-5d2b';

const VALID_REGISTER = {
	challenge: 'AQIDBAUG',
	user_id: 'BwgJCgs',
	rp_id: 'example.com'
};

const VALID_LOGIN = {
	challenge: 'AQIDBAUG',
	rp_id: 'example.com',
	allow_credentials: [] as unknown[]
};

const credentialsCreate = vi.fn(async () => null);
const credentialsGet = vi.fn(async () => null);

beforeEach(() => {
	credentialsCreate.mockClear();
	credentialsGet.mockClear();
	vi.stubGlobal('navigator', {
		credentials: { create: credentialsCreate, get: credentialsGet }
	});
});

afterEach(() => {
	vi.unstubAllGlobals();
});

function clientReturning(body: string, status = 200): ApiClient {
	const fetchFn = vi.fn(
		async () =>
			new Response(body, {
				status,
				headers: { 'content-type': 'application/json' }
			})
	);
	return new ApiClient({ baseUrl: 'https://api.example.com', fetchFn });
}

function expectTypedShapeFailure(failure: unknown, status = 200): void {
	expect(failure).toBeInstanceOf(ApiError);
	const apiError = failure as ApiError;
	expect(apiError.name).toBe('ApiError');
	expect(apiError.status).toBe(status);
	expect(apiError.code).toBe('request_failed');
	expect(apiError.retryable).toBe(false);
	expect(apiError.paywall).toBeNull();
	expect(apiError.message.length).toBeGreaterThan(0);
	expect(apiError.message).not.toContain(BODY_SENTINEL);
	expect(credentialsCreate).not.toHaveBeenCalled();
	expect(credentialsGet).not.toHaveBeenCalled();
}

function withoutField(
	body: Record<string, unknown>,
	field: string
): Record<string, unknown> {
	const copy: Record<string, unknown> = { ...body, note: BODY_SENTINEL };
	delete copy[field];
	return copy;
}

function withField(
	body: Record<string, unknown>,
	field: string,
	value: unknown
): Record<string, unknown> {
	return { ...body, note: BODY_SENTINEL, [field]: value };
}

const MALFORMED_VARIANTS = ['missing', 'empty', 'number', 'null'] as const;
type MalformedVariant = (typeof MALFORMED_VARIANTS)[number];

function malformedBody(
	valid: Record<string, unknown>,
	field: string,
	variant: MalformedVariant
): Record<string, unknown> {
	switch (variant) {
		case 'missing':
			return withoutField(valid, field);
		case 'empty':
			return withField(valid, field, '');
		case 'number':
			return withField(valid, field, 42);
		case 'null':
			return withField(valid, field, null);
	}
}

describe('registerStart rejects malformed challenge/user_id/rp_id fields', () => {
	it.each(
		(['challenge', 'user_id', 'rp_id'] as const).flatMap((field) =>
			MALFORMED_VARIANTS.map((variant) => ({ field, variant }))
		)
	)('rejects a $variant $field before any credentials call', async ({ field, variant }) => {
		const client = clientReturning(
			JSON.stringify(malformedBody(VALID_REGISTER, field, variant))
		);

		const failure = await client
			.registerStart('ada@example.com')
			.catch((error: unknown) => error);

		expectTypedShapeFailure(failure);
	});
});

describe('loginStart rejects malformed challenge/rp_id fields', () => {
	it.each(
		(['challenge', 'rp_id'] as const).flatMap((field) =>
			MALFORMED_VARIANTS.map((variant) => ({ field, variant }))
		)
	)('rejects a $variant $field before any credentials call', async ({ field, variant }) => {
		const client = clientReturning(
			JSON.stringify(malformedBody(VALID_LOGIN, field, variant))
		);

		const failure = await client
			.loginStart('ada@example.com')
			.catch((error: unknown) => error);

		expectTypedShapeFailure(failure);
	});
});

describe('passkey-start rejects non-object success bodies', () => {
	it('rejects a null register body', async () => {
		const client = clientReturning('null');

		const failure = await client
			.registerStart('ada@example.com')
			.catch((error: unknown) => error);

		expectTypedShapeFailure(failure);
	});
});

describe('passkey-start valid-flow controls', () => {
	it('passes a valid register triple through unchanged', async () => {
		const client = clientReturning(JSON.stringify(VALID_REGISTER));

		await expect(client.registerStart('ada@example.com')).resolves.toEqual(
			VALID_REGISTER
		);
		expect(credentialsCreate).not.toHaveBeenCalled();
		expect(credentialsGet).not.toHaveBeenCalled();
	});

	it('preserves the typed 401 for registerStart instead of a shape failure', async () => {
		const client = clientReturning(JSON.stringify({ error: 'unauthorized' }), 401);

		const failure = await client
			.registerStart('ada@example.com')
			.catch((error: unknown) => error);

		expect(failure).toBeInstanceOf(ApiError);
		expect((failure as ApiError).status).toBe(401);
		expect((failure as ApiError).code).toBe('unauthorized');
		expect(credentialsCreate).not.toHaveBeenCalled();
		expect(credentialsGet).not.toHaveBeenCalled();
	});
});
