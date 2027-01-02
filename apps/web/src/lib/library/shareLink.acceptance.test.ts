import { createTestListener } from '../listener/testing.js';
import { onMount } from 'svelte';
import { render } from 'svelte/server';
import { describe, expect, it, onTestFinished, vi } from 'vitest';
import TracksPage from '../../routes/library/tracks/+page.svelte';
import type { PickedId } from '../catalogue/ids.js';
import { getAppPlayer } from '../player/appPlayerContext.js';
import { createPlayerController } from '../player/controller.svelte.js';
import type { PlaybackElement } from '../player/playbackElement.js';
import { createQueue, currentTrack } from '../player/queue.js';
import { resolveShareTarget } from '../player/shareTimestamp.js';
import { LIBRARY_AUTH_CONTEXT_KEY, LIBRARY_QUEUE_KEY } from './cache.js';
import { rowsFromLibrary } from './library-rows.js';
import { playRows } from './play-rows.js';
import * as library from './refresh.js';

vi.mock('$app/navigation', () => ({ afterNavigate: vi.fn() }));
vi.mock('../player/appPlayerContext.js', () => ({ getAppPlayer: vi.fn() }));
vi.mock(import('svelte'), async (original) => ({
	...await original(),
	onMount: vi.fn()
}));

const LIBRARY_IDS = ['share-coral', 'share-pine', 'share-ember'];
const binding = 'A'.repeat(43);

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

async function refreshShare(scenario?: 'play coral' | 'resume coral' | 'seek coral' | 'leave coral waiting' | 'reload consumed link') {
	const location = new URL('https://example.test/library/tracks?track=share-pine&t=1:30');
	vi.stubGlobal('window', Object.assign(new EventTarget(), { location }));
	const saved = new Map<string, string>();
	const queueKey = `${LIBRARY_QUEUE_KEY}.listener`;
	const consumed = scenario === 'reload consumed link';
	const waiting = scenario === 'resume coral' || scenario === 'seek coral' || scenario === 'leave coral waiting';
	if (consumed) {
		saved.set(LIBRARY_AUTH_CONTEXT_KEY, 'listener');
		saved.set(queueKey, JSON.stringify({ orderIds: ['share-coral'], currentId: 'share-coral' }));
	}
	const storageScope = {
		getItem: (key: string) => saved.get(key) ?? null,
		setItem: (key: string, value: string) => saved.set(key, value),
		removeItem: (key: string) => saved.delete(key)
	};
	const coral = { id: 'share-coral', title: 'Coral', artist: '', streamUrl: '/audio/share-coral' };
	const queue = createQueue(waiting ? [coral] : []);
	const player = Object.assign(createPlayerController(queue, { flush: async () => {} }), {
		claimShareEntry: vi.fn(() => !consumed)
	});
	vi.mocked(getAppPlayer, { partial: true }).mockReturnValue(player);
	onTestFinished(() => {
		player.destroy();
		vi.mocked(getAppPlayer).mockReset();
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
	const initial = consumed ? ['share-coral', 'share-ember', 'share-pine'] : ['share-coral', 'share-ember'];
	const refreshed = ['share-ember', 'share-pine', 'share-pine', 'share-coral'];
	for (const ids of [initial, refreshed]) {
		await refresher.refresh(async () => Response.json(ids.map((id) => ({ id, streamUrl: `/audio/${id}` }))));
	}
	expect(loads).toHaveLength(2);
	vi.spyOn(library, 'createLibraryRefresher').mockImplementationOnce(({ onStateChange }) => ({
		...refresher,
		refresh: async () => {
			const accountSession = {
				generation: 'generation', signal: new AbortController().signal, isCurrent: () => true,
				run: async <T>(work: () => T) => work()
			};
			const receipt = {
				authoritative: true, authBoundary: false, isCurrent: () => true, deviceScope: 'listener', storageScope,
				accountSession, sessionBinding: binding
			};
			onStateChange?.(loads[0]!, receipt);
			if (scenario === 'play coral') void playRows(getAppPlayer(), rowsFromLibrary(createTestListener().owner.ownAll(loads[0]!.items)), 'share-coral' as PickedId);
			if (waiting) {
				const audio = Object.assign(new EventTarget(), {
					selfRendered: true as const, isConnected: true, paused: true, ended: false, error: null, readyState: 4,
					currentTime: 0, duration: 180, seekable: { length: 1, start: () => 0, end: () => 180 },
					getAttribute: () => coral.streamUrl,
					play: async () => { audio.paused = false; },
					pause: () => { audio.paused = true; }
				});
				player.media.attach(audio as unknown as PlaybackElement);
				if (scenario === 'resume coral') void player.media.playCurrent();
				if (scenario === 'seek coral') player.media.seek(player.media.attachmentVersion, 9);
			}
			onStateChange?.(loads[1]!, receipt);
		}
	}));
	vi.mocked(onMount).mockImplementationOnce((mount) => {
		const cleanup = mount();
		if (typeof cleanup === 'function') onTestFinished(() => cleanup());
	});

	const html = render(TracksPage).body;
	return { html, player, savedQueue: saved.get(queueKey) };
}

it('selects a missing shared track when Refresh makes it available at the same URL', async () => {
	const { html, player } = await refreshShare();
	const rows = html.match(/<li\b[^>]*data-testid="library-item"[^>]*>/g) ?? [];
	expect(rows).toHaveLength(3);
	expect(html.includes('library-share-invalid')).toBe(false);
	expect(rows.filter((row) => row.includes('data-highlighted'))).toEqual([expect.stringContaining('data-id="share-pine"')]);
	expect(player.queue.snapshot.tracks.map((track) => track.id)).toEqual(['share-pine']);
	expect(currentTrack(player.queue.snapshot)?.id).toBe('share-pine');
	expect(player.media.pendingShareSeek?.seconds).toBe(90);
});

it('keeps the song played while the shared track was missing when Refresh finds it', async () => {
	const { player } = await refreshShare('play coral');
	expect(currentTrack(player.queue.snapshot)?.id).toBe('share-coral');
	expect(player.queue.snapshot.tracks.map((track) => track.id)).toEqual(['share-coral', 'share-ember']);
	expect(player.media.pendingShareSeek).toBeNull();
});

it.each([
	['resume coral', { paused: false, currentTime: 0 }],
	['seek coral', { paused: true, currentTime: 9 }],
	['leave coral waiting', { paused: true, currentTime: 0 }]
] as const)('only marks the shared track that Refresh finds while a song is in the player: %s', async (scenario, state) => {
	const { html, player } = await refreshShare(scenario);
	expect(player.queue.snapshot.tracks.map((track) => track.id)).toEqual(['share-coral']);
	expect(currentTrack(player.queue.snapshot)?.id).toBe('share-coral');
	expect(player.media.audio).toMatchObject(state);
	expect(player.media.pendingShareSeek).toBeNull();
	expect(html.includes('library-share-invalid')).toBe(false);
	expect(html.match(/<li\b[^>]*data-highlighted[^>]*>/g)).toEqual([expect.stringContaining('data-id="share-pine"')]);
});

it('keeps a consumed share out of the restored queue for the verified listener', async () => {
	const { player, savedQueue } = await refreshShare('reload consumed link');
	expect(player.claimShareEntry).toHaveBeenCalledWith(binding);
	expect(player.queue.snapshot.tracks.map((track) => track.id)).toEqual(['share-coral']);
	expect(currentTrack(player.queue.snapshot)?.id).toBe('share-coral');
	expect(JSON.parse(savedQueue!)).toEqual({ orderIds: ['share-coral'], currentId: 'share-coral' });
});
