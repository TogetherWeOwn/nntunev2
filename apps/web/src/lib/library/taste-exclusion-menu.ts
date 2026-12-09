import type { TasteKind } from '../api/client.js';
import type { MenuAction } from '../interactions/context-menu.js';
import { tasteExclusions } from '../settings/taste-exclusions.svelte.js';

/** The taste-profile entry for a track or playlist menu; absent until the member's exclusions are known. */
export function tasteExclusionActions(kind: TasteKind, id: string): MenuAction[] {
	if (!tasteExclusions.loaded) return [];
	const out = tasteExclusions.has(kind, id);
	return [{
		label: out ? 'Include in your taste profile' : 'Exclude from your taste profile',
		run: () => void tasteExclusions.set(kind, id, !out)
	}];
}
