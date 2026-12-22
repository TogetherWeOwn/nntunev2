import type { AccountSession } from '../auth-fence.js';

export const openCredits = (recordingMbid: string, asker?: AccountSession) => import('./TrackCredits.svelte').then((dialog) => {
	if (!asker || asker.isCurrent()) dialog.mountCredits(recordingMbid, asker?.signal);
}, () => {});
