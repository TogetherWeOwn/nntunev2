import type { RecordingId } from './ids.js';

export const openCredits = (recordingMbid: RecordingId) => import('./TrackCredits.svelte').then((dialog) => dialog.mountCredits(recordingMbid), () => {});
