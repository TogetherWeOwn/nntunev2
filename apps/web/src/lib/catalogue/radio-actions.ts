import { heldAccountSession, type AccountSession } from '../auth-fence.js';
import type { MenuAction } from '../interactions/context-menu.js';
import type { AppPlayer } from '../player/appPlayerContext.js';
import type { CatalogueTrack } from './client.js';
import type { TrackRow } from '../ui/track-table.js';
import { recordingIds } from '../library/playlist-rows.js';
import { pressedBy } from './play.js';
import type { RadioSeed } from './radio.js';

export const radioAction = (player: AppPlayer, label: string, seeds: readonly RadioSeed[], name: string): MenuAction => ({
	label, run: () => {
		const presser = pressedBy();
		void import('./radio.js').then((radio) => radio.startRadio(player, seeds, name, undefined, presser));
	}
});

export const smartShuffleAction = (player: AppPlayer, songs: readonly CatalogueTrack[], asker?: AccountSession) => ({
	label: 'Smart Shuffle', run: () => {
		const presser = asker ?? pressedBy();
		void import('./radio.js').then((radio) => radio.smartShuffle(player, songs, asker, presser));
	}
});

export const enhanceAction = (id: string): MenuAction => ({
	label: 'Enhance', run: () => {
		const session = heldAccountSession();
		void import('./radio.js').then((radio) => radio.enhancePlaylist(id, session));
	}
});

export const playlistRadioAction = (player: AppPlayer, recordings: readonly string[], name: string, asker?: AccountSession) => ({
	label: 'Start playlist radio', run: () => {
		const presser = asker ?? pressedBy();
		void import('./radio.js').then((radio) => radio.startRadio(player, radio.trackSeeds(recordings), name, asker, presser));
	}
});

export const songRadio = (player: AppPlayer, asker?: AccountSession) => (row: TrackRow) => {
	const [mbid] = recordingIds([row]), presser = asker ?? pressedBy();
	if (mbid) void import('./radio.js').then((radio) => radio.startRadio(player, [{ kind: 'track', mbid }], row.title, asker, presser));
};
