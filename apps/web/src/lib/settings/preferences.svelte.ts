import { isLocale, translate, type Locale, type MessageKey } from '../i18n/messages.js';

// Browser-local choices, like Appearance: no account, no network. `explicit` and `autoplay` are
// stored for the features that read them (explicit flag on tracks, radio); the Now playing view
// reads `showNowPlaying` when it opens.
const KEY = 'nntune:preferences:v1';

type Preferences = { explicit: boolean; autoplay: boolean; showNowPlaying: boolean; locale: Locale };

const DEFAULTS: Preferences = { explicit: true, autoplay: true, showNowPlaying: true, locale: 'en' };

function read(): Preferences {
	try {
		const raw: unknown = JSON.parse(window.localStorage.getItem(KEY) ?? '{}');
		const saved = typeof raw === 'object' && raw !== null ? (raw as Record<string, unknown>) : {};
		const flag = (name: 'explicit' | 'autoplay' | 'showNowPlaying') =>
			typeof saved[name] === 'boolean' ? saved[name] : DEFAULTS[name];
		return {
			explicit: flag('explicit'),
			autoplay: flag('autoplay'),
			showNowPlaying: flag('showNowPlaying'),
			locale: isLocale(saved.locale) ? saved.locale : DEFAULTS.locale
		};
	} catch {
		return DEFAULTS;
	}
}

function createPreferences() {
	let current = $state<Preferences>(DEFAULTS);
	let loaded = false;

	return {
		get explicit() {
			return current.explicit;
		},
		get autoplay() {
			return current.autoplay;
		},
		get showNowPlaying() {
			return current.showNowPlaying;
		},
		get locale() {
			return current.locale;
		},
		/** Reads the saved choices once, on the client, over the server-rendered defaults. */
		load() {
			if (loaded) return;
			loaded = true;
			current = read();
		},
		set(patch: Partial<Preferences>) {
			current = { ...current, ...patch };
			try {
				window.localStorage.setItem(KEY, JSON.stringify(current));
			} catch {
				// Storage refused: the choice still applies until the page closes.
			}
		}
	};
}

export const preferences = createPreferences();

/** Looks up a string in the member's language. Reactive: reads `preferences.locale`. */
export const t = (key: MessageKey): string => translate(preferences.locale, key);
