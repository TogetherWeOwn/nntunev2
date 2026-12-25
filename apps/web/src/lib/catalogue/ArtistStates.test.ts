import { render } from 'svelte/server';
import { expect, test } from 'vitest';
import { ApiClient } from '../api/client.js';
import contractRaw from '../../../../../workers/api/tests/fixtures/api-web-contract.json?raw';
import ArtistStates from './ArtistStates.svelte';
import { refusedView } from './artist-view.svelte.js';
import { readArtist } from './client.js';

const { refusals } = JSON.parse(contractRaw) as { refusals: Record<string, { status: number; body: unknown }> };

async function shown(status: number, body: unknown) {
	const fetchFn: typeof fetch = async () => Response.json(body, { status });
	const cause = await readArtist(
		new ApiClient({ baseUrl: '', fetchFn }), '5b11f4ce-a62d-471e-81fc-a69a8278c7da', new AbortController().signal, false
	).then(() => expect.unreachable('the read was refused'), (error: unknown) => error);
	const view = refusedView(cause);
	return { kind: view.kind, html: render(ArtistStates, { props: { view, onretry: () => {} } }).body };
}

test('a member whose plan has ended sees why the artist is paused and where to manage billing', async () => {
	const { status, body } = refusals['lapsed']!;
	const { kind, html } = await shown(status, body);
	expect(kind).toBe('paused');
	expect(html).toContain('Your subscription has lapsed');
	expect(html).toContain('href="/account/billing"');
	expect(html).not.toContain('Something went wrong');
});

test('an account outside private listening learns it has no access and what to do, with no reason given', async () => {
	const { status, body } = refusals['private-listening']!;
	const { kind, html } = await shown(status, body);
	expect(kind).toBe('private');
	expect(html).toContain('this account doesn’t have access');
	expect(html).toContain('href="mailto:support@nntune.com"');
	expect(html).toContain('Try again');
	expect(html).not.toMatch(/Something went wrong|subscription|billing|\bplans?\b|invit|member|removed|ended|expired/i);
});

test.each([
	['a plan refusal', { code: 'forbidden', message: 'track requests need a paid plan', retryable: false }],
	['the same words without the typed reason', { code: 'forbidden', message: 'private listening access required', retryable: false }],
	['another reason', { code: 'forbidden', message: 'no', reason: 'other', retryable: false }],
	['another code', { code: 'turnstile_required', message: 'no', reason: 'private_listening', retryable: false }],
	['no JSON object', 'private_listening']
])('an unrelated 403 (%s) keeps the generic error', async (_, body) => {
	const { kind, html } = await shown(403, body);
	expect(kind).toBe('error');
	expect(html).toContain('Something went wrong');
});
