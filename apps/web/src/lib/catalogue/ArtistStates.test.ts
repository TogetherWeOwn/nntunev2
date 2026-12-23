import { render } from 'svelte/server';
import { expect, test } from 'vitest';
import { toPaywallModel } from '../billing/planLimit.js';
import ArtistStates from './ArtistStates.svelte';

test('a member whose term ended sees why the artist is paused and where to manage billing', () => {
	const paywall = toPaywallModel({ status: 402, headers: new Headers(), body: { code: 'subscription_required', reason: 'lapsed' } });
	expect(paywall?.kind).toBe('terminal');
	const html = render(ArtistStates, { props: { view: { kind: 'paused', paywall: paywall! }, onretry: () => {} } }).body;
	expect(html).toContain('Your subscription has lapsed');
	expect(html).toContain('href="/account/billing"');
	expect(html).not.toContain('Something went wrong');
});
