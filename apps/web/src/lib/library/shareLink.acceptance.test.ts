import { onMount } from 'svelte';
import { render } from 'svelte/server';
import { describe, expect, it, vi } from 'vitest';
import TracksPage from '../../routes/library/tracks/+page.svelte';
import { getAppPlayer } from '../player/appPlayerContext.js';
import { createPlayerController } from '../player/controller.svelte.js';
import { createQueue, currentTrack } from '../player/queue.js';
import { resolveShareTarget } from '../player/shareTimestamp.js';
import * as library from './refresh.js';

vi.mock('$app/navigation', () => ({ afterNavigate: vi.fn() }));
vi.mock('../player/appPlayerContext.js', () => ({ getAppPlayer: vi.fn() }));
vi.mock(import('svelte'), async (original) => ({
	...await original(),
	onMount: vi.fn()
}));

const LIBRARY_IDS = ['share-coral', 'share-pine', 'share-ember'];

describe('reused helper contract with library-shaped ids (controls: pass now, must stay green)', () => {

	it('LIBSHARE-U10 resolveShareTarget is never partial against loaded ids', () => {
		expect(resolveShareTarget({ track: 'share-pine', t: '1:30' }, LIBRARY_IDS)).toEqual({
			trackId: 'share-pine',
			seconds: 90
		});
		expect(resolveShareTarget({ track: 'share-pine', t: '77.8' }, LIBRARY_IDS)).toEqual({
			trackId: 'share-pine',
			seconds: 77.8
		});
		for (const track of [null, '', 'no-such-track', 'demo-track', ' Share-Pine ']) {
			expect(resolveShareTarget({ track, t: '90' }, LIBRARY_IDS)).toBeNull();
		}
		for (const t of [null, '', 'soon', '-3']) {
			expect(resolveShareTarget({ track: 'share-coral', t }, LIBRARY_IDS)).toBeNull();
		}
		expect(resolveShareTarget({ track: 'share-coral', t: '90' }, [])).toBeNull();
	});
});

it('selects a missing shared track when Refresh makes it available at the same URL', async ({ onTestFinished }) => {
	const location = new URL('https://example.test/library/tracks?track=share-pine&t=1:30');
	vi.stubGlobal('window', Object.assign(new EventTarget(), { location }));
	const player = createPlayerController(createQueue([]), { flush: async () => {} });
	vi.mocked(getAppPlayer, { partial: true }).mockReturnValueOnce(player);
	onTestFinished(() => {
		player.destroy();
		vi.restoreAllMocks();
		vi.unstubAllGlobals();
	});

	// Server rendering is synchronous. Replay both authoritative loads during one page mount.
	const loads: library.LibraryRefreshState[] = [];
	const refresher = library.createLibraryRefresher({
		sessionStorage: () => null,
		invalidateLibraryCache: () => {},
		onStateChange(state, update) {
			if (update.authoritative) loads.push({ ...state });
		}
	});
	const initial = ['share-coral', 'share-ember'];
	const refreshed = ['share-ember', 'share-pine', 'share-pine', 'share-coral'];
	for (const ids of [initial, refreshed]) {
		await refresher.refresh(async () => Response.json(ids.map((id) => ({ id, streamUrl: `/audio/${id}` }))));
	}
	expect(loads).toHaveLength(2);
	vi.spyOn(library, 'createLibraryRefresher').mockImplementationOnce(({ onStateChange }) => ({
		...refresher,
		refresh: async () => {
			for (const state of loads) {
				onStateChange?.(state, { authoritative: true, authBoundary: false, isCurrent: () => true });
			}
		}
	}));
	vi.mocked(onMount).mockImplementationOnce((mount) => {
		const cleanup = mount();
		if (typeof cleanup === 'function') onTestFinished(() => cleanup());
	});

	const html = render(TracksPage).body;
	const rows = html.match(/<li\b[^>]*data-testid="library-item"[^>]*>/g) ?? [];
	expect(rows).toHaveLength(3);
	expect(html.includes('library-share-invalid')).toBe(false);
	expect(rows.filter((row) => row.includes('data-highlighted'))).toEqual([expect.stringContaining('data-id="share-pine"')]);
	expect(player.queue.snapshot.tracks.map((track) => track.id)).toEqual(['share-pine']);
	expect(currentTrack(player.queue.snapshot)?.id).toBe('share-pine');
	expect(player.media.pendingShareSeek?.seconds).toBe(90);
});
