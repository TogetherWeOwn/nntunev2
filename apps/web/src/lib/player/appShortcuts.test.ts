import { get, writable } from 'svelte/store';
import { describe, expect, it, vi } from 'vitest';
import type { AppPlayer } from './appPlayerContext.js';
import { handleAppShortcut, type ShortcutHelpHost } from './appShortcuts.js';
import { setup } from './fixtures/browserPlayback.js';

const goto = vi.hoisted(() => vi.fn());
vi.mock('$app/navigation', () => ({ goto }));

function fixture(status = 'paused') {
	const media = {
		playCurrent: vi.fn(),
		pauseCurrent: vi.fn(),
		repeat: writable('off'),
		setRepeat: vi.fn(),
		sound: { state: writable({ volume: 0.5, muted: false, restricted: false, ready: true }), setVolume: vi.fn(), toggleMute: vi.fn() }
	};
	const connect: { pending?: object } = {};
	const player = { media, connect, transportStatus: status, selection: { canPlay: true }, queue: writable({ currentIndex: 0, tracks: [{}, {}] }) } as unknown as AppPlayer;
	const help: ShortcutHelpHost = { isOpen: () => false, open: vi.fn() };
	return { media, player, help, connect };
}

/** The browser's own player, while no start waits for another device. */
function realPlayer() {
	const made = setup();
	Object.assign(made.player, { connect: {} });
	return made;
}

function press(key: string, player: AppPlayer, help: ShortcutHelpHost, flags: object = {}, scope: object = {}) {
	const event = { key, target: { tagName: 'BODY' }, preventDefault: vi.fn(), ...flags } as unknown as KeyboardEvent;
	handleAppShortcut(event, player, help, { querySelector: () => null, querySelectorAll: () => [], ...scope } as unknown as Document);
	return event;
}
const hit = { altKey: true, shiftKey: true };

describe('app shortcuts', () => {
	it('Space plays when paused and pauses when playing, without the page scrolling', () => {
		const idle = fixture();
		expect(press(' ', idle.player, idle.help).preventDefault).toHaveBeenCalled();
		expect(idle.media.playCurrent).toHaveBeenCalled();
		const live = fixture('playing');
		press(' ', live.player, live.help);
		expect(live.media.pauseCurrent).toHaveBeenCalled();
	});

	it('leaves Space alone when nothing can play', () => {
		const { player, help } = fixture('unavailable');
		expect(press(' ', player, help).preventDefault).not.toHaveBeenCalled();
	});

	it('Space brings up a start that waits for another device', () => {
		const { media, player, help, connect } = fixture('unavailable');
		connect.pending = {};
		expect(press(' ', player, help).preventDefault).toHaveBeenCalled();
		expect(media.playCurrent).toHaveBeenCalled();
	});

	it.each(['k', ' '])('opens a restored song that has not been opened yet with "%s"', async (key) => {
		const { player, media, requests } = realPlayer();
		expect([get(media.playbackStatus), media.audio]).toEqual(['unavailable', undefined]);
		expect(press(key, player as AppPlayer, fixture().help).preventDefault).toHaveBeenCalled();
		await vi.waitFor(() => expect(media.audio?.paused).toBe(false));
		expect(requests().map(({ track_id }) => track_id)).toEqual(['first']);
	});

	it.each(['k', ' '])('retries a failed song with "%s", as the Play button does', async (key) => {
		const { player, media, play, attach, requests } = realPlayer();
		await play(0);
		const audio = attach();
		audio.failAt(36);
		expect(player.transportStatus).toBe('error');
		expect(press(key, player as AppPlayer, fixture().help).preventDefault).toHaveBeenCalled();
		await vi.waitFor(() => expect(audio.load).toHaveBeenCalledTimes(1));
		await vi.waitFor(() => expect(audio.paused).toBe(false));
		expect([media.audio, audio.currentTime, requests().at(-1).play_id]).toEqual([audio, 36, 'play-1']);
	});

	it.each([['Play', 'k'], ['Play', ' '], ['Retry', 'k'], ['Retry', ' ']])(
		'keeps the first %s request when "%s" is pressed before the server replies', async (action, key) => {
			const { player, media, play, attach, delayGrant, requests } = realPlayer();
			if (action === 'Retry') {
				await play(0);
				attach().failAt(36);
			}
			const delayed = delayGrant();
			const playing = action === 'Retry' ? media.retryCurrent() : media.playCurrent();
			await delayed.started;
			expect(press(key, player as AppPlayer, fixture().help).preventDefault).toHaveBeenCalled();
			delayed.reply(undefined);
			await playing;
			await vi.waitFor(() => expect(media.audio?.paused).toBe(false));
			expect(requests().map(({ play_id }) => play_id)).toEqual(action === 'Retry' ? [undefined, 'play-1'] : [undefined]);
		}
	);

	it.each(['k', ' '])('plays a restored song when "%s" is pressed again after the queue was edited', async (key) => {
		const { player, media, delayGrant, requests } = realPlayer();
		const delayed = delayGrant();
		press(key, player as AppPlayer, fixture().help);
		await delayed.started;
		expect(player.moveQueuedTrack(1, 0)).toBe(true);
		expect(press(key, player as AppPlayer, fixture().help).preventDefault).toHaveBeenCalled();
		delayed.reply(undefined);
		await vi.waitFor(() => expect(media.audio?.paused).toBe(false));
		expect(requests().map(({ track_id }) => track_id)).toEqual(['first', 'first']);
	});

	it.each(['k', ' '])('leaves a picked song that starts again after a queue edit alone when "%s" is pressed', async (key) => {
		const { player, media, delayGrant, requests } = realPlayer();
		const edit = () => expect(player.moveQueuedTrack(1, 0)).toBe(true);
		const delayed = delayGrant();
		player.playQueued(0);
		await delayed.started;
		edit();
		expect(press(key, player as AppPlayer, fixture().help).preventDefault).toHaveBeenCalled();
		expect(requests()).toHaveLength(1);
		edit();
		delayed.reply(undefined);
		await vi.waitFor(() => expect(media.audio?.paused).toBe(false));
		expect(requests().map(({ track_id }) => track_id)).toEqual(['first', 'first']);
	});

	it('waits for a retry that is already running, without the page scrolling', () => {
		const { media, player, help } = fixture('retrying');
		expect(press(' ', player, help).preventDefault).toHaveBeenCalled();
		expect(media.playCurrent).not.toHaveBeenCalled();
		expect(media.pauseCurrent).not.toHaveBeenCalled();
	});

	it('leaves Space alone when the queue is empty', () => {
		const { player, requests } = realPlayer();
		player.clearQueuedTracks();
		expect(press(' ', player as AppPlayer, fixture().help).preventDefault).not.toHaveBeenCalled();
		expect(requests()).toEqual([]);
	});

	it('steps the volume by five percent with Shift and an arrow', () => {
		const { media, player, help } = fixture();
		press('ArrowUp', player, help, { shiftKey: true });
		expect(media.sound.setVolume).toHaveBeenLastCalledWith(0.55);
		press('ArrowDown', player, help, { shiftKey: true });
		expect(media.sound.setVolume).toHaveBeenLastCalledWith(0.45);
		press('ArrowDown', player, help);
		expect(media.sound.setVolume).toHaveBeenCalledTimes(2);
	});

	it('cycles repeat through queue and one, and opens help on ?', () => {
		const { media, player, help } = fixture();
		press('r', player, help);
		expect(media.setRepeat.mock.lastCall?.[0]).toBe('queue');
		media.repeat.set('one');
		press('r', player, help);
		expect(media.setRepeat.mock.lastCall?.[0]).toBe('off');
		press('?', player, help, { shiftKey: true });
		expect(help.open).toHaveBeenCalled();
	});

	it('does nothing while the help dialog is open or a key repeats', () => {
		const { media, player } = fixture();
		const open: ShortcutHelpHost = { isOpen: () => true, open: vi.fn() };
		press('k', player, open);
		press('k', player, { isOpen: () => false, open: vi.fn() }, { repeat: true });
		expect(media.playCurrent).not.toHaveBeenCalled();
	});

	it('opens pages client-side with Alt+Shift and Mod+comma', () => {
		const { player, help } = fixture();
		goto.mockClear();
		for (const [key, code, href] of [['H', 'KeyH', '/home'], ['J', 'KeyJ', '/now-playing'], ['S', 'KeyS', '/library/liked'],
			['Q', 'KeyQ', '/queue'], ['0', 'Digit0', '/library']] as const) {
			expect(press(key, player, help, { ...hit, code }).preventDefault).toHaveBeenCalled();
			expect(goto).toHaveBeenLastCalledWith(href);
		}
		press(',', player, help, { ctrlKey: true });
		expect(goto).toHaveBeenLastCalledWith('/settings');
	});

	it('uses the Library chips when they are on screen and the Library page otherwise', () => {
		const { player, help } = fixture();
		goto.mockClear();
		const chip = { getClientRects: () => [{}], getAttribute: () => 'false', click: vi.fn() };
		press('2', player, help, { ...hit, code: 'Digit2' }, { querySelector: (selector: string) => selector.includes('Filter artists') ? chip : null });
		expect(chip.click).toHaveBeenCalled();
		expect(goto).not.toHaveBeenCalled();
		press('3', player, help, { ...hit, code: 'Digit3' });
		expect(goto).toHaveBeenLastCalledWith('/library');
	});

	it('acts on Ctrl+F, Ctrl+S and Ctrl+R only when there is something to act on', () => {
		const { media, player, help } = fixture();
		expect(press('f', player, help, { ctrlKey: true }).preventDefault).not.toHaveBeenCalled();
		const input = { getClientRects: () => [{}], focus: vi.fn(), select: vi.fn() };
		const found = press('f', player, help, { ctrlKey: true }, { querySelector: (selector: string) => selector.includes('Search in list') ? input : null });
		expect(found.preventDefault).toHaveBeenCalled();
		expect(input.focus).toHaveBeenCalled();
		expect(press('s', player, help, { ctrlKey: true }).preventDefault).not.toHaveBeenCalled();
		expect(press('r', player, help, { ctrlKey: true }).preventDefault).toHaveBeenCalled();
		expect(media.setRepeat.mock.lastCall?.[0]).toBe('queue');
	});

	it('leaves Ctrl+R and Ctrl+S to the browser when repeat and shuffle would do nothing', () => {
		const empty = fixture();
		(empty.player.queue as unknown as { set(value: object): void }).set({ currentIndex: -1, tracks: [] });
		for (const [key, flags] of [['r', { ctrlKey: true }], ['s', { ctrlKey: true }], ['r', {}], ['s', {}]] as const) {
			expect(press(key, empty.player, empty.help, flags).preventDefault).not.toHaveBeenCalled();
		}
		expect(empty.media.setRepeat).not.toHaveBeenCalled();
		const queued = fixture();
		expect(press('r', queued.player, queued.help, { ctrlKey: true }).preventDefault).toHaveBeenCalled();
		expect(press('s', queued.player, queued.help, { ctrlKey: true }).preventDefault).not.toHaveBeenCalled();
	});

	it('Ctrl+K focuses the search box even from a text field', () => {
		const { player, help } = fixture();
		const input = { getClientRects: () => [{}], focus: vi.fn(), select: vi.fn() };
		const event = press('k', player, help, { ctrlKey: true, target: { tagName: 'INPUT', type: 'search' } }, { querySelector: (selector: string) => selector.includes('topbar') ? input : null });
		expect(event.preventDefault).toHaveBeenCalled();
		expect(input.select).toHaveBeenCalled();
	});

	it('Ctrl+/ opens help and Alt+J opens the focused row menu', () => {
		const { player, help } = fixture();
		press('/', player, help, { ctrlKey: true });
		expect(help.open).toHaveBeenCalled();
		const more = { click: vi.fn() };
		const row = { querySelector: () => more };
		press('j', player, help, { altKey: true, code: 'KeyJ' }, { activeElement: { closest: () => row } });
		expect(more.click).toHaveBeenCalled();
		expect(press('j', player, help, { altKey: true, code: 'KeyJ' }).preventDefault).not.toHaveBeenCalled();
	});
});
