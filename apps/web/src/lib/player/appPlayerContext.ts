import { createContext } from 'svelte';
import type { createPlayerController } from './controller.svelte.js';
import type { createCurrentTrackFavorite } from './currentTrackFavorite.svelte.js';

/** Window-level player features the app shell hosts for every page. */
export interface PlayerTools {
	readonly miniPlayerOpen: boolean;
	readonly miniPlayerSupported: boolean;
	toggleMiniPlayer(): void;
	openShortcuts(from?: HTMLElement): void;
}

type AppPlayer = ReturnType<typeof createPlayerController> & {
	claimShareEntry?: (restoredQueue?: boolean) => boolean;
	currentFavorite: ReturnType<typeof createCurrentTrackFavorite>;
	tools?: PlayerTools;
};

export const [getAppPlayer, setAppPlayer] = createContext<AppPlayer>();
export type { AppPlayer };
