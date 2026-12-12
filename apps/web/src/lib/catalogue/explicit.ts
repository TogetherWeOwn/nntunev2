import { preferences } from '../settings/preferences.svelte.js';

/** A song the member asked not to see: marked explicit while Allow explicit content is off. A song with no mark is never hidden. */
export const explicitHidden = (track: { explicit?: boolean }) => !preferences.explicit && track.explicit === true;
