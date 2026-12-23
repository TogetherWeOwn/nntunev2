import { heldAccountSession } from '../auth-fence.js';
import type { MenuAction } from '../interactions/context-menu.js';
import type { AppPlayer } from '../player/appPlayerContext.js';
import type { CatalogueTrack } from './client.js';
import type { TrackRow } from '../ui/track-table.js';
import { recordingIds } from '../library/playlist-rows.js';
import type { RadioSeed } from './radio.js';
import type { AccountSession } from '../auth-fence.js';

export const radioAction = (player: AppPlayer, label: string, seeds: readonly RadioSeed[], name: string): MenuAction => ({
	label, run: () => void import('./radio.js').then((radio) => radio.startRadio(player, seeds, name))
});

export const smartShuffleAction = (player: AppPlayer, songs: readonly CatalogueTrack[]): MenuAction => ({
	label: 'Smart Shuffle', run: () => void import('./radio.js').then((radio) => radio.smartShuffle(player, songs))
});

export const enhanceAction = (id: string): MenuAction => ({
	label: 'Enhance', run: () => {
		const session = heldAccountSession();
		void import('./radio.js').then((radio) => radio.enhancePlaylist(id, session));
	}
});

export const playlistRadioAction = (player: AppPlayer, recordings: readonly string[], name: string): MenuAction => ({
	label: 'Start playlist radio', run: () => void import('./radio.js').then((radio) => radio.startRadio(player, radio.trackSeeds(recordings), name))
});

export const songRadio = (player: AppPlayer, asker?: AccountSession) => (row: TrackRow) => {
	const [mbid] = recordingIds([row]);
	if (mbid) void import('./radio.js').then((radio) => radio.startRadio(player, [{ kind: 'track', mbid }], row.title, asker));
};
