/**
 * Shared keyboard shortcuts for the app and demo players.
 *
 * `SHORTCUTS` is the single table: the key resolver, the help dialog and the
 * app handler all read it. Everything else here is a pure helper with no DOM
 * globals and no listeners, so unit tests can pin the map with plain fakes.
 * Each player owns its listener and the transport calls. Guards are
 * structural (tag names, roles, rect counts) on purpose: real DOM nodes
 * satisfy them and so do test doubles.
 */

export type ShortcutAction =
	| 'toggle-play'
	| 'next-track'
	| 'previous-track'
	| 'seek-back'
	| 'seek-forward'
	| 'restart-track'
	| 'toggle-mute'
	| 'volume-up'
	| 'volume-down'
	| 'toggle-like'
	| 'toggle-queue'
	| 'toggle-now-playing-panel'
	| 'shuffle-upcoming'
	| 'cycle-repeat'
	| 'focus-search'
	| 'filter-list'
	| 'row-menu'
	| 'go-home'
	| 'go-now-playing'
	| 'go-liked'
	| 'go-queue'
	| 'go-library'
	| 'go-playlists'
	| 'go-artists'
	| 'go-albums'
	| 'go-settings'
	| 'open-shortcuts'
	| 'close-shortcuts';

export type ShortcutGroup = 'Playback' | 'Queue' | 'Navigation';

export interface ShortcutDef {
	action: ShortcutAction;
	group: ShortcutGroup;
	label: string;
	/**
	 * Bindings written as `[Mod+|Ctrl+][Alt+][Shift+]key`. `Mod` is Ctrl or Cmd, `Ctrl` is Ctrl only,
	 * and a bare letter ignores Shift. Alt combos match the physical key, so Option on a Mac works.
	 */
	keys: readonly string[];
	/** Extra bindings only the signed-in app honours; the demo player keeps `keys`. */
	appKeys?: readonly string[];
	/** Only the signed-in app can do this; the demo player ignores it. */
	appOnly?: true;
}

/** Seconds each seek binding moves the audio. */
export const SEEK_SECONDS = 10;

export const SHORTCUTS: readonly ShortcutDef[] = [
	{ action: 'toggle-play', group: 'Playback', label: 'Play / pause', keys: ['k', ' '] },
	{ action: 'next-track', group: 'Playback', label: 'Next track', keys: ['n'] },
	{ action: 'previous-track', group: 'Playback', label: 'Previous track', keys: ['p'] },
	{ action: 'seek-back', group: 'Playback', label: `Seek back ${SEEK_SECONDS} seconds`, keys: ['j', 'Shift+ArrowLeft'] },
	{ action: 'seek-forward', group: 'Playback', label: `Seek forward ${SEEK_SECONDS} seconds`, keys: ['l', 'Shift+ArrowRight'] },
	{ action: 'restart-track', group: 'Playback', label: 'Restart track', keys: ['0'] },
	{ action: 'toggle-mute', group: 'Playback', label: 'Mute / unmute', keys: ['m'] },
	{ action: 'volume-up', group: 'Playback', label: 'Volume up', keys: ['Shift+ArrowUp'], appOnly: true },
	{ action: 'volume-down', group: 'Playback', label: 'Volume down', keys: ['Shift+ArrowDown'], appOnly: true },
	{ action: 'toggle-like', group: 'Playback', label: 'Like this song', keys: ['f', 'Alt+Shift+b'], appOnly: true },
	{ action: 'toggle-queue', group: 'Queue', label: 'Show or hide the queue', keys: ['q'], appOnly: true },
	{ action: 'shuffle-upcoming', group: 'Queue', label: 'Shuffle upcoming tracks', keys: ['s'], appKeys: ['Ctrl+s'] },
	{ action: 'cycle-repeat', group: 'Queue', label: 'Cycle repeat: Off / Queue / One', keys: ['r'], appKeys: ['Ctrl+r'] },
	{ action: 'row-menu', group: 'Queue', label: 'Open the menu for the focused song', keys: ['Alt+j'], appOnly: true },
	{ action: 'focus-search', group: 'Navigation', label: 'Search', keys: ['/', 'Mod+k'], appOnly: true },
	{ action: 'filter-list', group: 'Navigation', label: 'Filter the current list', keys: ['Mod+f'], appOnly: true },
	{ action: 'go-home', group: 'Navigation', label: 'Go to Home', keys: ['Alt+Shift+h'], appOnly: true },
	{ action: 'go-now-playing', group: 'Navigation', label: 'Go to Now playing', keys: ['Alt+Shift+j'], appOnly: true },
	{ action: 'go-liked', group: 'Navigation', label: 'Go to Liked Songs', keys: ['Alt+Shift+s'], appOnly: true },
	{ action: 'go-queue', group: 'Navigation', label: 'Go to Queue', keys: ['Alt+Shift+q'], appOnly: true },
	{ action: 'go-library', group: 'Navigation', label: 'Go to Your Library', keys: ['Alt+Shift+0'], appOnly: true },
	{ action: 'go-playlists', group: 'Navigation', label: 'Show playlists in Your Library', keys: ['Alt+Shift+1'], appOnly: true },
	{ action: 'go-artists', group: 'Navigation', label: 'Show artists in Your Library', keys: ['Alt+Shift+2'], appOnly: true },
	{ action: 'go-albums', group: 'Navigation', label: 'Show albums in Your Library', keys: ['Alt+Shift+3'], appOnly: true },
	{ action: 'toggle-now-playing-panel', group: 'Navigation', label: 'Show or hide the Now playing view', keys: ['Alt+Shift+r'], appOnly: true },
	{ action: 'go-settings', group: 'Navigation', label: 'Open Settings', keys: ['Mod+,'], appOnly: true },
	{ action: 'open-shortcuts', group: 'Navigation', label: 'Open this shortcuts dialog', keys: ['?'], appKeys: ['Mod+/'] },
	{ action: 'close-shortcuts', group: 'Navigation', label: 'Close this dialog', keys: ['Escape'] }
];

export const SHORTCUT_GROUPS: readonly ShortcutGroup[] = ['Playback', 'Queue', 'Navigation'];

/** What the demo player can do: every shortcut that is not app-only. */
export const DEMO_SHORTCUT_ACTIONS: readonly ShortcutAction[] =
	SHORTCUTS.filter((shortcut) => !shortcut.appOnly).map((shortcut) => shortcut.action);

/** The bindings a player honours: the demo keeps `keys`, the app adds `appKeys`. */
export function keysFor(shortcut: ShortcutDef, app: boolean): readonly string[] {
	return app ? [...shortcut.keys, ...(shortcut.appKeys ?? [])] : shortcut.keys;
}

const comboMap = (app: boolean): ReadonlyMap<string, ShortcutAction> =>
	new Map(SHORTCUTS.flatMap((shortcut) => keysFor(shortcut, app).map((key) => [key, shortcut.action] as const)));
const DEMO_COMBOS = comboMap(false);
const APP_COMBOS = comboMap(true);

const CHIP_LABELS: Readonly<Record<string, string>> = {
	' ': 'Space', Escape: 'Esc', ArrowUp: '↑', ArrowDown: '↓', ArrowLeft: '←', ArrowRight: '→'
};
const MODIFIERS = new Set(['Mod', 'Ctrl', 'Alt', 'Shift']);

/** True on Apple platforms, where `Mod` is Cmd and Alt is Option. */
export function isMacPlatform(): boolean {
	return typeof navigator !== 'undefined' && /^Mac/.test(navigator.platform);
}

/** The glyphs shown for one binding, for example `Alt+Shift+h` becomes Alt, Shift and H. */
export function chipsForKey(combo: string, mac = false): string[] {
	const parts = combo.split('+');
	const modified = parts.some((part) => part === 'Mod' || part === 'Ctrl' || part === 'Alt');
	return parts.map((part) => {
		if (part === 'Mod') return mac ? 'Cmd' : 'Ctrl';
		if (part === 'Alt') return mac ? 'Option' : 'Alt';
		if (MODIFIERS.has(part)) return part;
		return CHIP_LABELS[part] ?? (modified ? part.toUpperCase() : part);
	});
}

/** Resolve a bare key to its shortcut action, or null when unbound. */
export function actionForKey(key: string): ShortcutAction | null {
	return APP_COMBOS.get(key.length === 1 ? key.toLowerCase() : key) ?? null;
}

function keyFromCode(code: unknown): string | null {
	const match = typeof code === 'string' ? /^(?:Key([A-Z])|Digit(\d))$/.exec(code) : null;
	return match ? (match[1] ?? match[2]!).toLowerCase() : null;
}

/** The binding strings an event could match; Ctrl can satisfy both `Ctrl+` and `Mod+`. */
function combosFor(event: Pick<KeyboardEvent, 'key' | 'code' | 'shiftKey' | 'ctrlKey' | 'metaKey' | 'altKey'>): string[] {
	const base = (event.altKey ? keyFromCode(event.code) : null) ?? event.key;
	const key = base.length === 1 ? base.toLowerCase() : base;
	if (!event.ctrlKey && !event.metaKey && !event.altKey) return [base.length === 1 ? key : (event.shiftKey ? 'Shift+' : '') + key];
	const rest = `${event.altKey ? 'Alt+' : ''}${event.shiftKey ? 'Shift+' : ''}${key}`;
	return [
		...(event.ctrlKey && !event.metaKey ? [`Ctrl+${rest}`] : []),
		...(event.ctrlKey || event.metaKey ? [`Mod+${rest}`] : []),
		...(event.ctrlKey || event.metaKey ? [] : [rest])
	];
}

const isChord = (combo: string) => /^(Mod|Ctrl|Alt)\+/.test(combo);

type Targetish = {
	isContentEditable?: unknown;
	tagName?: unknown;
	type?: unknown;
	getAttribute?: (name: string) => string | null;
	closest?: (selectors: string) => unknown;
};

const NON_TEXT_INPUTS = new Set(['range', 'checkbox', 'radio', 'button', 'submit', 'reset', 'image', 'color', 'file']);

function asTarget(target: unknown): Targetish | null {
	return typeof target === 'object' && target !== null ? (target as Targetish) : null;
}

/**
 * True while the key event targets a typing surface (text input, textarea,
 * select/option or contenteditable region). `isContentEditable` is inherited,
 * so targets nested inside an editable region are covered too. Sliders,
 * checkboxes and buttons are not typing surfaces; `ownsKey` covers the keys
 * they keep.
 */
export function isTypingTarget(target: unknown): boolean {
	const candidate = asTarget(target);
	if (!candidate) return false;
	if (candidate.isContentEditable === true) return true;
	if (candidate.tagName === 'INPUT') return typeof candidate.type !== 'string' || !NON_TEXT_INPUTS.has(candidate.type);
	return candidate.tagName === 'TEXTAREA' || candidate.tagName === 'SELECT' || candidate.tagName === 'OPTION';
}

const PRESS_ROLES = new Set(['button', 'switch', 'checkbox', 'radio', 'menuitem', 'tab', 'option', 'link']);
const NAVIGATION_KEYS = new Set(['ArrowUp', 'ArrowDown', 'ArrowLeft', 'ArrowRight', 'Home', 'End', 'PageUp', 'PageDown']);

/**
 * True when the focused control already acts on this key: Space on buttons,
 * links, switches and checkboxes; arrows on sliders and native media; every
 * key inside menus and lists that run their own type-ahead.
 */
export function ownsKey(target: unknown, combo: string): boolean {
	const candidate = asTarget(target);
	if (!candidate) return false;
	if (typeof candidate.closest === 'function' &&
		candidate.closest('[role="menu"], [role="menubar"], [role="listbox"], [role="tree"], [role="grid"]')) return true;
	const tag = candidate.tagName;
	const role = candidate.getAttribute?.('role') ?? '';
	const bare = combo.replace('Shift+', '');
	if (tag === 'AUDIO' || tag === 'VIDEO') return combo === ' ' || NAVIGATION_KEYS.has(bare);
	if (tag === 'INPUT' && candidate.type === 'range') return NAVIGATION_KEYS.has(bare);
	if (combo !== ' ') return false;
	return tag === 'BUTTON' || tag === 'A' || tag === 'SUMMARY' || tag === 'INPUT' || PRESS_ROLES.has(role);
}

/**
 * Minimal surface the modal guard needs; the real `Document` satisfies
 * it (`querySelector` result widens to `unknown`, `NodeListOf` is an
 * `ArrayLike`).
 */
export interface ModalScope {
	querySelector(selectors: string): unknown;
	querySelectorAll(selectors: string): ArrayLike<unknown>;
}

function isRendered(candidate: unknown): boolean {
	if (typeof candidate !== 'object' || candidate === null) return false;
	const element = candidate as { getClientRects?: () => ArrayLike<unknown> };
	return typeof element.getClientRects === 'function' && element.getClientRects().length > 0;
}

/** True while a modal dialog (native or `role="dialog"`) captures keys. */
export function isModalOpen(scope: ModalScope): boolean {
	if (scope.querySelector('dialog[open]')) return true;
	const dialogs = scope.querySelectorAll('[role="dialog"]');
	for (let index = 0; index < dialogs.length; index += 1) {
		if (isRendered(dialogs[index])) return true;
	}
	return false;
}

/** Text entry only: a select is not a place where chord shortcuts get typed. */
function isTextEntry(target: unknown): boolean {
	return isTypingTarget(target) && (target as { tagName?: unknown }).tagName !== 'SELECT' &&
		(target as { tagName?: unknown }).tagName !== 'OPTION';
}

/**
 * The action a key event asks for, or null when something else owns it.
 * `supported` limits the answer to what the caller can do; the demo player
 * leaves it at its default. `app` adds the bindings only the signed-in app honours.
 */
export function actionForShortcutEvent(
	event: KeyboardEvent,
	scope: ModalScope,
	supported: readonly ShortcutAction[] = DEMO_SHORTCUT_ACTIONS,
	app = false
): ShortcutAction | null {
	// Prior ownership and IME keys (including the legacy 229 signal) win.
	if (event.defaultPrevented || event.isComposing || event.keyCode === 229) return null;
	const combos = app ? APP_COMBOS : DEMO_COMBOS;
	const combo = combosFor(event).find((candidate) => combos.has(candidate));
	const action = combo ? combos.get(combo) ?? null : null;
	if (!combo || !action || !supported.includes(action)) return null;
	// The caller can close its own dialog, but must leave other dialogs alone.
	if (action === 'close-shortcuts') return action;
	if (isModalOpen(scope)) return null;
	// Search takes the focus from anywhere, including a text field.
	if (combo === 'Mod+k') return action;
	const chord = isChord(combo);
	if (chord ? isTextEntry(event.target) : isTypingTarget(event.target) || ownsKey(event.target, combo)) return null;
	return action;
}
