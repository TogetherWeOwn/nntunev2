import { describe, expect, it } from 'vitest';
import { buildShareQuery } from './shareTimestamp.js';
import queueSource from './PlayerQueue.svelte?raw';
import queueShareSource from './queueShare.ts?raw';
import librarySource from '../../routes/library/+page.svelte?raw';

describe('Library queue link copy', () => {
	it('declares a labeled native copy action for a queue row', () => {
		expect(queueSource).toMatch(
			/<button[^>]*type="button"[^>]*data-testid="queue-copy-link"[^>]*aria-label=/
		);
		expect(librarySource).toContain('oncopylink={(id) => void queueShare.copy(id)}');
	});

	it('declares the polite status region', () => {
		expect(librarySource).toContain('data-testid="queue-share-status" aria-live="polite"');
	});

	it('declares a labeled readonly fallback URL', () => {
		expect(librarySource).toContain('<label for="queue-share-url">Queued track link</label>');
		expect(librarySource).toMatch(
			/<input[^>]*id="queue-share-url"[^>]*data-testid="queue-share-fallback"[^>]*\breadonly\b[^>]*value={queueShareFallbackUrl}/
		);
	});

	it('associates the fallback URL with manual copy instructions', () => {
		expect(librarySource).toContain('aria-describedby="queue-share-instructions"');
		expect(librarySource).toContain(
			'id="queue-share-instructions" data-testid="queue-share-instructions"'
		);
		expect(librarySource).toContain('Select the link and press Ctrl+C or Cmd+C to copy it.');
	});
});

describe('queue share encoding', () => {
	it('reuses buildShareQuery for the copied Library link', () => {
		expect(queueShareSource).toContain('/library?${buildShareQuery(id, seconds)}');
	});

	it('avoids the legacy execCommand fallback', () => {
		expect(queueShareSource).not.toContain('execCommand');
		expect(librarySource).not.toContain('execCommand');
	});

	it('copy query matches buildShareQuery floor + encode semantics (control)', () => {
		// Fractional floors, encoded ids, zero valid; invalid throws (RangeError).
		// The Playwright spec asserts copied URLs equal these shapes.
		expect(buildShareQuery('second-signal', 95.9)).toBe('track=second-signal&t=95');
		expect(buildShareQuery('demo-track', 0)).toBe('track=demo-track&t=0');
		expect(buildShareQuery('a b&c', 5)).toBe('track=a%20b%26c&t=5');
		expect(() => buildShareQuery('demo-track', Number.NaN)).toThrow(RangeError);
		expect(() => buildShareQuery('demo-track', -1)).toThrow(RangeError);
		expect(() => buildShareQuery('', 10)).toThrow(RangeError);
	});
});
