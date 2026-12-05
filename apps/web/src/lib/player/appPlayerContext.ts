import { createContext } from 'svelte';
import type { createPlayerController } from './controller.svelte.js';
import type { createCurrentTrackFavorite } from './currentTrackFavorite.svelte.js';

type AppPlayer = ReturnType<typeof createPlayerController> & {
	claimShareEntry?: (restoredQueue?: boolean) => boolean;
	currentFavorite: ReturnType<typeof createCurrentTrackFavorite>;
};

export const [getAppPlayer, setAppPlayer] = createContext<AppPlayer>();
