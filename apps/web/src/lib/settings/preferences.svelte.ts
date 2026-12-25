import type { CatalogueTrack, ListedTrack } from '../catalogue/client.js';
import { isLocale, translate, type Locale, type MessageKey } from '../i18n/messages.js';

const KEY = 'nntune:preferences:v1';

type Preferences = { explicit: boolean; showNowPlaying: boolean; locale: Locale };

const DEFAULTS: Preferences = { explicit: true, showNowPlaying: true, locale: 'en' };

function read(): Preferences {
	try {
		const raw: unknown = JSON.parse(window.localStorage.getItem(KEY) ?? '{}');
		const saved = typeof raw === 'object' && raw !== null ? (raw as Record<string, unknown>) : {};
		const flag = (name: 'explicit' | 'showNowPlaying') =>
			typeof saved[name] === 'boolean' ? saved[name] : DEFAULTS[name];
		return {
			explicit: flag('explicit'),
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
		/** Whether Allow explicit content lets a list show, play or queue this song. */
		allows: <T extends ListedTrack>(track: T): track is T & CatalogueTrack => current.explicit || !track.explicit,
		get showNowPlaying() {
			return current.showNowPlaying;
		},
		get locale() {
			return current.locale;
		},
		load() {
			if (loaded) return;
			loaded = true;
			current = read();
			window.addEventListener('storage', ({ key }) => {
				if (key === KEY) current = read();
			});
		},
		set(patch: Partial<Preferences>) {
			current = { ...current, ...patch };
			try {
				window.localStorage.setItem(KEY, JSON.stringify(current));
			} catch {}
		}
	};
}

export const preferences = createPreferences();

export const t = (key: MessageKey): string => translate(preferences.locale, key);
