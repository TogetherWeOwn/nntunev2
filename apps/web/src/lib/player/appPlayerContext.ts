import { createContext } from 'svelte';
import type { createPlayerController } from './controller.svelte.js';
import type { createDeviceConnect } from './connect.svelte.js';
import type { createCurrentTrackFavorite } from './currentTrackFavorite.svelte.js';

type AppPlayer = ReturnType<typeof createPlayerController> & {
	claimShareEntry?: (restoredQueue?: boolean) => boolean;
	currentFavorite: ReturnType<typeof createCurrentTrackFavorite>;
	connect: ReturnType<typeof createDeviceConnect>;
};

export const [getAppPlayer, setAppPlayer] = createContext<AppPlayer>();
