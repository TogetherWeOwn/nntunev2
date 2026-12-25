import type { AccountSession } from '../auth-fence.js';
import type { RecordingId } from './ids.js';

export const openCredits = (recordingMbid: RecordingId, asker?: AccountSession) => import('./TrackCredits.svelte').then((dialog) => {
	if (!asker || asker.isCurrent()) dialog.mountCredits(recordingMbid, asker?.signal);
}, () => {});
