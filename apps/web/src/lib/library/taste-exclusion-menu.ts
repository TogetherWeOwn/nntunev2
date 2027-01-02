import type { TasteKind } from '../api/client.js';
import type { AccountSession } from '../auth-fence.js';
import type { MenuAction } from '../interactions/context-menu.js';
import { tasteExclusions } from '../settings/taste-exclusions.svelte.js';

export function tasteExclusionActions(kind: TasteKind, id: string, asker?: AccountSession): MenuAction[] {
	if (!id || !tasteExclusions.loaded) return [];
	const out = tasteExclusions.has(kind, id);
	return [{
		label: out ? 'Include in your taste profile' : 'Exclude from your taste profile',
		run: () => void tasteExclusions.set(kind, id, !out, asker)
	}];
}
