export const openCredits = (recordingMbid: string) => import('./TrackCredits.svelte').then((dialog) => dialog.mountCredits(recordingMbid), () => {});
