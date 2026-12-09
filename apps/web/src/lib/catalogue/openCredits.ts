/** Opens the Credits dialog for a recording. The dialog loads on first use, so menus that offer it stay small. */
export const openCredits = (recordingMbid: string) => import('./TrackCredits.svelte').then((dialog) => dialog.mountCredits(recordingMbid), () => {});
