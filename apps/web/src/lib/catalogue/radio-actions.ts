import { heldAccountSession, type AccountSession } from '../auth-fence.js';
import type { MenuAction } from '../interactions/context-menu.js';
import type { AppPlayer } from '../player/appPlayerContext.js';
import type { CatalogueTrack } from './client.js';
import type { TrackRow } from '../ui/track-table.js';
import { recordingIds } from '../library/playlist-rows.js';
import { claimPlay } from '../latest.js';
import { pressedBy } from './play.js';
import type { RadioSeed } from './radio.js';

/** Loads the radio code and starts it for this press. The press takes its turn now, so a control pressed while the code loads wins. */
export function openRadio(player: AppPlayer, seeds: readonly RadioSeed[] | ((radio: typeof import('./radio.js')) => readonly RadioSeed[]), name: string, asker?: AccountSession): void {
	const presser = asker ?? pressedBy(), current = claimPlay();
	void import('./radio.js').then((radio) => radio.startRadio(player, typeof seeds === 'function' ? seeds(radio) : seeds, name, asker, presser, current));
}

export const radioAction = (player: AppPlayer, label: string, seeds: readonly RadioSeed[], name: string): MenuAction => ({
	label, run: () => openRadio(player, seeds, name)
});

export const smartShuffleAction = (player: AppPlayer, songs: readonly CatalogueTrack[], asker?: AccountSession) => ({
	label: 'Smart Shuffle', run: () => {
		const presser = asker ?? pressedBy(), current = claimPlay();
		void import('./radio.js').then((radio) => radio.smartShuffle(player, songs, asker, presser, current));
	}
});

export const enhanceAction = (id: string): MenuAction => ({
	label: 'Enhance', run: () => {
		const session = heldAccountSession();
		void import('./radio.js').then((radio) => radio.enhancePlaylist(id, session));
	}
});

export const playlistRadioAction = (player: AppPlayer, recordings: readonly string[], name: string, asker?: AccountSession) => ({
	label: 'Start playlist radio', run: () => openRadio(player, (radio) => radio.trackSeeds(recordings), name, asker)
});

export const songRadio = (player: AppPlayer, asker?: AccountSession) => (row: TrackRow) => {
	const [mbid] = recordingIds([row]);
	if (mbid) openRadio(player, [{ kind: 'track', mbid }], row.title, asker);
};
