import { describe, expect, it } from 'vitest';
import {
	actionForKey,
	actionForShortcutEvent,
	isModalOpen,
	isTypingTarget,
	ownsKey,
	chipsForKey,
	SHORTCUTS,
	SHORTCUT_GROUPS,
	keysFor,
	type ModalScope
} from './shortcuts.js';
import { appShortcutActions, playbackShortcutActions } from './appShortcuts.js';

describe('actionForKey', () => {

	it('matches letter keys case-insensitively so Shift does not void them', () => {
		expect(actionForKey('K')).toBe('toggle-play');
		expect(actionForKey('N')).toBe('next-track');
	});

	it('binds Space as an alias of play and pause', () => {
		expect(actionForKey(' ')).toBe('toggle-play');
		expect(actionForKey('Escape')).toBe('close-shortcuts');
	});

	it('returns null for unbound and multi-character keys', () => {
		expect(actionForKey('ArrowRight')).toBeNull();
		expect(actionForKey('Enter')).toBeNull();
		expect(actionForKey('F1')).toBeNull();
	});
});

it('resolves only unclaimed player keys outside editing surfaces and modals', () => {
	const scope = (modal: boolean): ModalScope => ({ querySelector: () => modal, querySelectorAll: () => [] });
	const resolve = (key: string, flags = {}, modal = false) => actionForShortcutEvent({ key, ...flags } as KeyboardEvent, scope(modal));
	for (const flags of [{ defaultPrevented: true }, { ctrlKey: true }, { metaKey: true },
		{ altKey: true }, { isComposing: true }, { keyCode: 229 }]) {
		expect(resolve('k', flags)).toBeNull();
		expect(resolve('Escape', flags, true)).toBeNull();
	}
	expect(resolve('?', { shiftKey: true })).toBe('open-shortcuts');
	expect(resolve('0', { target: { tagName: 'SELECT' } })).toBeNull();
	expect(resolve('j', {}, true)).toBeNull();
	expect(resolve('Escape', {}, true)).toBe('close-shortcuts');
});

describe('isTypingTarget', () => {
	it('treats inputs and textareas as typing targets', () => {
		expect(isTypingTarget({ tagName: 'INPUT' })).toBe(true);
		expect(isTypingTarget({ tagName: 'TEXTAREA' })).toBe(true);
	});

	it('treats contenteditable regions as typing targets', () => {
		expect(isTypingTarget({ tagName: 'DIV', isContentEditable: true })).toBe(true);
	});

	it('lets transport keys through on buttons, audio and body', () => {
		expect(isTypingTarget({ tagName: 'BUTTON' })).toBe(false);
		expect(isTypingTarget({ tagName: 'AUDIO' })).toBe(false);
		expect(isTypingTarget({ tagName: 'BODY' })).toBe(false);
	});

	it('is inert for null and non-element targets', () => {
		expect(isTypingTarget(null)).toBe(false);
		expect(isTypingTarget(undefined)).toBe(false);
		expect(isTypingTarget({})).toBe(false);
	});
});

describe('isModalOpen', () => {
	function scope(modal: unknown, roleDialogs: unknown[] = []): ModalScope {
		return {
			querySelector: () => modal,
			querySelectorAll: () => roleDialogs
		};
	}

	it('reports an open native dialog as modal', () => {
		expect(isModalOpen(scope({ tagName: 'DIALOG' }))).toBe(true);
	});

	it('reports a visible role=dialog as modal', () => {
		const visible = { getClientRects: () => [{ width: 10 }] };
		expect(isModalOpen(scope(null, [visible]))).toBe(true);
	});

	it('ignores hidden role=dialog regions', () => {
		const hidden = { getClientRects: () => [] };
		expect(isModalOpen(scope(null, [hidden]))).toBe(false);
	});
});

describe('the shortcut table', () => {
	it('binds each key once and fills every group the dialog renders', () => {
		const keys = SHORTCUTS.flatMap((shortcut) => keysFor(shortcut, true));
		expect(new Set(keys).size).toBe(keys.length);
		for (const group of SHORTCUT_GROUPS) expect(SHORTCUTS.some((shortcut) => shortcut.group === group)).toBe(true);
	});

	it('shows Shift combos as separate chips', () => {
		expect(chipsForKey('Shift+ArrowUp')).toEqual(['Shift', '↑']);
		expect(chipsForKey('Alt+Shift+h')).toEqual(['Alt', 'Shift', 'H']);
		expect(chipsForKey('Mod+k')).toEqual(['Ctrl', 'K']);
		expect(chipsForKey('Mod+k', true)).toEqual(['Cmd', 'K']);
		expect(chipsForKey('Alt+j', true)).toEqual(['Option', 'J']);
		expect(chipsForKey('Mod+,')).toEqual(['Ctrl', ',']);
		expect(chipsForKey(' ')).toEqual(['Space']);
		expect(chipsForKey('?')).toEqual(['?']);
	});

	it('lets the app handle every row and the mini player only the playback rows', () => {
		expect(appShortcutActions).toEqual(SHORTCUTS.map((shortcut) => shortcut.action));
		expect([...playbackShortcutActions].sort()).toEqual([
			'next-track',
			'previous-track',
			'restart-track',
			'seek-back',
			'seek-forward',
			'toggle-like',
			'toggle-mute',
			'toggle-play',
			'volume-down',
			'volume-up'
		]);
	});
});

describe('global resolution', () => {
	const scope: ModalScope = { querySelector: () => null, querySelectorAll: () => [] };
	const resolve = (key: string, flags: object = {}, supported?: Parameters<typeof actionForShortcutEvent>[2]) =>
		actionForShortcutEvent({ key, ...flags } as KeyboardEvent, scope, supported);

	it('resolves Space and Shift+arrows only where nothing else owns them', () => {
		expect(resolve(' ', { target: { tagName: 'BODY' } })).toBe('toggle-play');
		expect(resolve(' ', { target: { tagName: 'BUTTON' } })).toBeNull();
		expect(resolve(' ', { target: { tagName: 'A' } })).toBeNull();
		expect(resolve(' ', { target: { tagName: 'DIV', getAttribute: () => 'switch' } })).toBeNull();
		expect(resolve('ArrowRight', { shiftKey: true })).toBe('seek-forward');
		expect(resolve('ArrowRight')).toBeNull();
		expect(resolve('ArrowRight', { shiftKey: true, target: { tagName: 'INPUT', type: 'range' } })).toBeNull();
		expect(resolve('ArrowRight', { shiftKey: true, target: { tagName: 'AUDIO' } })).toBeNull();
	});

	it('keeps volume, like, queue and search to the app', () => {
		expect(resolve('ArrowUp', { shiftKey: true })).toBeNull();
		expect(resolve('ArrowUp', { shiftKey: true }, appShortcutActions)).toBe('volume-up');
		expect(resolve('ArrowDown')).toBeNull();
		expect(resolve('q')).toBeNull();
		expect(resolve('q', {}, appShortcutActions)).toBe('toggle-queue');
		expect(resolve('/', {}, appShortcutActions)).toBe('focus-search');
		expect(resolve('f', {}, appShortcutActions)).toBe('toggle-like');
	});

	it('leaves letters to buttons, sliders and menus that run their own type-ahead', () => {
		expect(resolve('k', { target: { tagName: 'BUTTON' } })).toBe('toggle-play');
		expect(resolve('k', { target: { tagName: 'INPUT', type: 'range' } })).toBe('toggle-play');
		expect(resolve('k', { target: { tagName: 'INPUT', type: 'search' } })).toBeNull();
		expect(resolve('k', { target: { tagName: 'LI', closest: () => ({}) } })).toBeNull();
	});
});

describe('chord shortcuts', () => {
	const scope: ModalScope = { querySelector: () => null, querySelectorAll: () => [] };
	const resolve = (key: string, flags: object = {}, app = true) =>
		actionForShortcutEvent({ key, ...flags } as KeyboardEvent, scope, appShortcutActions, app);
	const button = { tagName: 'BUTTON' };
	const field = { tagName: 'INPUT', type: 'search' };

	it('matches Ctrl or Cmd for Mod bindings and Ctrl alone for Ctrl bindings', () => {
		expect(resolve('k', { ctrlKey: true })).toBe('focus-search');
		expect(resolve('k', { metaKey: true })).toBe('focus-search');
		expect(resolve(',', { metaKey: true })).toBe('go-settings');
		expect(resolve('/', { ctrlKey: true })).toBe('open-shortcuts');
		expect(resolve('f', { ctrlKey: true })).toBe('filter-list');
		expect(resolve('s', { ctrlKey: true })).toBe('shuffle-upcoming');
		expect(resolve('r', { ctrlKey: true })).toBe('cycle-repeat');
		expect(resolve('s', { metaKey: true })).toBeNull();
		expect(resolve('a', { ctrlKey: true })).toBeNull();
	});

	it('matches Alt+Shift navigation by physical key, so Option on a Mac works', () => {
		expect(resolve('ˇ', { altKey: true, shiftKey: true, code: 'KeyH' })).toBe('go-home');
		expect(resolve('H', { altKey: true, shiftKey: true, code: 'KeyH' })).toBe('go-home');
		expect(resolve('¡', { altKey: true, shiftKey: true, code: 'Digit1' })).toBe('go-playlists');
		expect(resolve('b', { altKey: true, shiftKey: true, code: 'KeyB' })).toBe('toggle-like');
		expect(resolve('j', { altKey: true, code: 'KeyJ' })).toBe('row-menu');
		expect(resolve('h', { altKey: true, code: 'KeyH' })).toBeNull();
	});

	it('works from a focused button but not from a text field', () => {
		expect(resolve('H', { altKey: true, shiftKey: true, code: 'KeyH', target: button })).toBe('go-home');
		expect(resolve(',', { ctrlKey: true, target: button })).toBe('go-settings');
		expect(resolve('H', { altKey: true, shiftKey: true, code: 'KeyH', target: field })).toBeNull();
		expect(resolve('f', { ctrlKey: true, target: field })).toBeNull();
		expect(resolve('s', { ctrlKey: true, target: field })).toBeNull();
		expect(resolve('k', { ctrlKey: true, target: field })).toBe('focus-search');
		expect(resolve('H', { altKey: true, shiftKey: true, code: 'KeyH', target: { tagName: 'SELECT' } })).toBe('go-home');
	});

	it('stays quiet under a modal dialog and in the demo player', () => {
		const modal: ModalScope = { querySelector: () => ({}), querySelectorAll: () => [] };
		expect(actionForShortcutEvent({ key: 'k', ctrlKey: true } as KeyboardEvent, modal, appShortcutActions, true)).toBeNull();
		expect(resolve('s', { ctrlKey: true }, false)).toBeNull();
	});
});

describe('ownsKey', () => {
	it('names the keys native controls keep', () => {
		expect(ownsKey({ tagName: 'INPUT', type: 'range' }, 'Shift+ArrowLeft')).toBe(true);
		expect(ownsKey({ tagName: 'INPUT', type: 'range' }, 'k')).toBe(false);
		expect(ownsKey({ tagName: 'SUMMARY' }, ' ')).toBe(true);
		expect(ownsKey({ tagName: 'VIDEO' }, ' ')).toBe(true);
		expect(ownsKey(null, ' ')).toBe(false);
	});
});

describe('typing targets that are not text', () => {
	it('lets sliders and checkboxes keep the letter shortcuts', () => {
		expect(isTypingTarget({ tagName: 'INPUT', type: 'range' })).toBe(false);
		expect(isTypingTarget({ tagName: 'INPUT', type: 'checkbox' })).toBe(false);
		expect(isTypingTarget({ tagName: 'INPUT', type: 'number' })).toBe(true);
	});
});
