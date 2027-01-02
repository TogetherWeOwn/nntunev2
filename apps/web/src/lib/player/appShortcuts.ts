import { goto } from '$app/navigation';
import { flushSync } from 'svelte';
import { get } from 'svelte/store';
import { browserStorage } from '../library/cache.js';
import { shellQueue } from '../shell/queue-panel.svelte.js';
import type { AppPlayer } from './appPlayerContext.js';
import { shuffleUpcoming } from './queue.js';
import { actionForShortcutEvent, SHORTCUTS, type ShortcutAction } from './shortcuts.js';

export const VOLUME_STEP = 0.05;
const NEXT_REPEAT = { off: 'queue', queue: 'one', one: 'off' } as const;

export type ShortcutHelpHost = { isOpen(): boolean; open(from?: HTMLElement): void };

type Handler = (player: AppPlayer, help: ShortcutHelpHost, scope: Document) => boolean | void;

const visible = <T extends Element>(scope: Document, selector: string) => {
	const found = scope.querySelector<T>(selector);
	return found?.getClientRects().length ? found : null;
};
const go = (href: string): Handler => () => void goto(href);

const libraryChip = (label: string): Handler => (_player, _help, scope) => {
	const chip = () => visible<HTMLButtonElement>(scope, `[aria-label="Filter library"] [aria-label="Filter ${label}"]`);
	if (!chip()) {
		visible<HTMLButtonElement>(scope, '[aria-label="Filter library"] [aria-label="Clear filter"]')?.click();
		flushSync();
	}
	const found = chip();
	if (!found) return void goto('/library');
	if (found.getAttribute('aria-pressed') !== 'true') found.click();
};

const handlers: Partial<Record<ShortcutAction, Handler>> = {
	'toggle-play': ({ media, connect, selection, transportStatus: status }) => {
		// A start that waits for another device has nothing to play yet. As with the button, Play brings up that wait.
		if (connect.pending) return void media.playCurrent();
		if (!selection.canPlay || status === 'unavailable') return false;
		if (status === 'playing' || status === 'starting') return media.pauseCurrent();
		if (status === 'retrying' || media.awaitingCurrentGrant) return;
		if (status === 'error') void media.retryCurrent();
		else void media.playCurrent();
	},
	'next-track': ({ media, queue }) => {
		const { currentIndex, tracks } = get(queue);
		if (currentIndex < 0 || currentIndex >= tracks.length - 1) return false;
		media.nextFromQueue('system');
	},
	'previous-track': ({ media, queue }) => {
		if (get(queue).currentIndex < 0) return false;
		media.previousFromTransport();
	},
	'restart-track': ({ media }) => {
		if (!get(media.seekFeedback).restartCanSeek) return false;
		media.restart();
	},
	'seek-back': ({ media }) => media.jump('back'),
	'seek-forward': ({ media }) => media.jump('forward'),
	'toggle-mute': ({ media }) => {
		if (!get(media.sound.state).ready) return false;
		media.sound.toggleMute();
	},
	'volume-up': ({ media }) => stepVolume(media, VOLUME_STEP),
	'volume-down': ({ media }) => stepVolume(media, -VOLUME_STEP),
	'toggle-like': ({ currentFavorite, queue }) => {
		const target = currentFavorite.view(queue.snapshot);
		if (!target || target.loading) return false;
		void currentFavorite.activate(target);
	},
	'toggle-queue': () => {
		if (!shellQueue.wide) return void goto('/queue');
		shellQueue.nowPlaying = false;
		shellQueue.open = !shellQueue.open;
	},
	'shuffle-upcoming': (player) => {
		const { currentIndex, tracks } = get(player.queue);
		if (currentIndex < 0 || tracks.length - currentIndex < 3) return false;
		player.replaceQueue(shuffleUpcoming(player.queue.snapshot));
	},
	'cycle-repeat': ({ media, queue }) => {
		if (get(queue).currentIndex < 0) return false;
		media.setRepeat(NEXT_REPEAT[get(media.repeat)], browserStorage('local'));
	},
	'focus-search': (_player, _help, scope) => {
		const input = visible<HTMLInputElement>(scope, '.nt-topbar-search input');
		if (!input) return false;
		input.focus();
		input.select();
	},
	'toggle-now-playing-panel': () => {
		if (!shellQueue.wide) return false;
		shellQueue.open = false;
		shellQueue.nowPlaying = !shellQueue.nowPlaying;
	},
	'filter-list': (_player, _help, scope) => {
		const selector = 'input[aria-label="Search in list"], #queue-filter-input';
		let input = visible<HTMLInputElement>(scope, selector);
		if (!input) {
			visible<HTMLButtonElement>(scope, 'button[aria-label="Search in list"]')?.click();
			flushSync();
			input = visible<HTMLInputElement>(scope, selector);
		}
		if (!input) return false;
		input.focus();
		input.select();
	},
	'row-menu': (_player, _help, scope) => {
		const row = (scope.activeElement as Element | null)?.closest('li[data-id]');
		const more = row?.querySelector<HTMLButtonElement>('[data-testid="track-more"]');
		if (!more) return false;
		more.click();
	},
	'go-home': go('/home'),
	'go-now-playing': go('/now-playing'),
	'go-liked': go('/library/liked'),
	'go-queue': go('/queue'),
	'go-library': go('/library'),
	'go-playlists': libraryChip('playlists'),
	'go-artists': libraryChip('artists'),
	'go-albums': libraryChip('albums'),
	'go-settings': go('/settings'),
	'open-shortcuts': (_player, help) => help.open()
};

function stepVolume(media: AppPlayer['media'], delta: number): boolean | void {
	const { ready, restricted, volume } = get(media.sound.state);
	if (!ready || restricted) return false;
	media.sound.setVolume(Math.min(1, Math.max(0, Math.round((volume + delta) * 100) / 100)));
}

// Escape is listed but handled by the topmost native dialog's cancel event.
export const appShortcutActions: readonly ShortcutAction[] = SHORTCUTS.map(({ action }) => action);

export const playbackShortcutActions: readonly ShortcutAction[] =
	SHORTCUTS.filter(({ group }) => group === 'Playback').map(({ action }) => action);

export function handleAppShortcut(
	event: KeyboardEvent, player: AppPlayer, help: ShortcutHelpHost, scope: Document = document,
	actions: readonly ShortcutAction[] = appShortcutActions
): void {
	const plain = !event.altKey && !event.ctrlKey && !event.metaKey;
	if (help.isOpen() || event.repeat || (plain && event.shiftKey && event.key.length === 1 && event.key !== '?')) return;
	const action = actionForShortcutEvent(event, scope, actions, true);
	const handler = action ? handlers[action] : undefined;
	if (handler && handler(player, help, scope) !== false) event.preventDefault();
}
