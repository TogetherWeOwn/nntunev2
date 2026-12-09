import type { MenuAction } from '../interactions/context-menu.js';
import { openShare } from './shareDialogStore.svelte.js';
import type { ShareTarget } from './target.js';

export function shareMenuAction(target: ShareTarget, openDialog: (target: ShareTarget) => void = (t) => openShare(t)): MenuAction {
	return { label: 'Share', run: () => openDialog(target) };
}
