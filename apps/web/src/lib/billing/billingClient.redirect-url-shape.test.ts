import { describe, expect, it, vi } from 'vitest';
import { BillingApiError, openPortal, startCheckout } from './billingClient';

function ok(body: unknown): Response {
	return new Response(JSON.stringify(body), { status: 200 });
}

function fetchReturning(body: unknown): typeof fetch {
	return vi.fn(async () => ok(body)) as unknown as typeof fetch;
}

async function expectTypedShapeError(
	attempt: Promise<string>,
	actionPattern: RegExp,
	forbidden: string[] = []
): Promise<void> {
	const failure: unknown = await attempt.catch((e: unknown) => e);
	expect(failure, 'redirect attempt must reject, not resolve').toBeInstanceOf(Error);
	expect(failure).not.toBeInstanceOf(TypeError);
	expect(failure).toBeInstanceOf(BillingApiError);
	const err = failure as BillingApiError;
	expect(err.name).toBe('BillingApiError');
	expect(err.status).toBe(200);
	expect(err.code).toBe('request_failed');
	expect(err.retryable).toBe(false);
	expect(err.paywall).toBeNull();
	expect(err.message).toMatch(actionPattern);
	expect(err.message).not.toMatch(/cannot read properties/i);
	expect(err.message).not.toMatch(/startsWith is not a function/i);
	for (const leak of forbidden) {
		expect(err.message).not.toContain(leak);
	}
}

const MALFORMED_BODIES: Array<[string, unknown]> = [
	['missing url ({})', {}],
	['null url', { url: null }],
	['numeric url', { url: 12345 }],
	['boolean url', { url: true }],
	['object url', { url: { href: 'https://checkout.stripe.com/c/pay_1' } }],
	['empty array url', { url: [] }],
	['array url wrapping a valid target', { url: ['https://checkout.stripe.com/c/pay_1'] }],
	['empty string url', { url: '' }],
	['blank string url', { url: '   ' }],
	['top-level null body', null],
	['top-level string body', 'https://checkout.stripe.com/c/pay_1'],
	['top-level array body', [{ url: 'https://checkout.stripe.com/c/pay_1' }]],
	['top-level number body', 42]
];

const CHECKOUT_OFF_ALLOWLIST: Array<[string, string]> = [
	['unrelated https host', 'https://evil.example/phish'],
	['host-suffix lookalike', 'https://checkout.stripe.com.evil.example/c/pay_1'],
	['userinfo-smuggled host', 'https://checkout.stripe.com@evil.example/c/pay_1'],
	['IP-literal host', 'https://203.0.113.7/c/pay_1']
];

const PORTAL_OFF_ALLOWLIST: Array<[string, string]> = [
	['unrelated https host', 'https://evil.example/phish'],
	['host-suffix lookalike', 'https://billing.stripe.com.evil.example/p/session_1'],
	['userinfo-smuggled host', 'https://billing.stripe.com@evil.example/p/session_1'],
	['IP-literal host', 'https://203.0.113.7/p/session_1']
];

const CHECKOUT_BAD_SCHEMES: Array<[string, string]> = [
	['plain http on the allowlisted host', 'http://checkout.stripe.com/c/pay_1'],
	['javascript scheme', 'javascript:alert(1)'],
	['data scheme', 'data:text/html;base64,PHNjcmlwdD5hbGVydCgxKTwvc2NyaXB0Pg==']
];

describe('startCheckout malformed 2xx bodies reject as typed errors', () => {
	it.each(MALFORMED_BODIES)('%s', async (_name, body) => {
		await expectTypedShapeError(startCheckout('plus', fetchReturning(body)), /checkout/i);
	});
});

describe('startCheckout off-allowlist https targets reject as typed errors', () => {
	it.each(CHECKOUT_OFF_ALLOWLIST)('%s', async (_name, url) => {
		await expectTypedShapeError(startCheckout('plus', fetchReturning({ url })), /checkout/i, [
			'evil.example',
			'203.0.113.7'
		]);
	});
});

describe('openPortal off-allowlist https targets reject as typed errors', () => {
	it.each(PORTAL_OFF_ALLOWLIST)('%s', async (_name, url) => {
		await expectTypedShapeError(openPortal(fetchReturning({ url })), /portal/i, [
			'evil.example',
			'203.0.113.7'
		]);
	});
});

describe('non-https redirect targets reject as typed errors', () => {
	it.each(CHECKOUT_BAD_SCHEMES)('checkout: %s', async (_name, url) => {
		await expectTypedShapeError(startCheckout('plus', fetchReturning({ url })), /checkout/i);
	});
});

describe('valid allowlisted https URLs still resolve verbatim', () => {

	it('preserves query strings on valid targets', async () => {
		const url = 'https://checkout.stripe.com/c/pay_123?prefilled_email=a%40b.example';
		await expect(startCheckout('plus', fetchReturning({ url }))).resolves.toBe(url);
	});
});

describe('caller redirect assignment', () => {
	it('never assigns an off-allowlist checkout URL to location.href', async () => {
		const location = { href: 'https://app.example/pricing' };
		const assign = (async () => {
			location.href = await startCheckout(
				'plus',
				fetchReturning({ url: 'https://evil.example/phish' })
			);
		})();
		await expectTypedShapeError(assign.then(() => location.href), /checkout/i, ['evil.example']);
		expect(location.href).toBe('https://app.example/pricing');
	});
});
