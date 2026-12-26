import { untrack } from 'svelte';
import type { TasteKind } from '../api/client.js';
import type { MenuAction } from '../interactions/context-menu.js';
import { listener, type ListenerOwner } from '../listener/index.svelte.js';
import { tasteExclusions, tasteExclusionsFor } from '../settings/taste-exclusions.svelte.js';

export function tasteExclusionActions(kind: TasteKind, id: string, explicitOwner?: ListenerOwner | null): MenuAction[] {
	const owner = explicitOwner ?? untrack(() => listener.current);
	const store = owner ? tasteExclusionsFor(owner) : tasteExclusions;
	if (!store.loaded) return [];
	const out = store.has(kind, id);
	return [{
		label: out ? 'Include in your taste profile' : 'Exclude from your taste profile',
		run: () => {
			if (!owner || !owner.ensureCurrent()) return;
			void tasteExclusionsFor(owner).set(kind, id, !out);
		}
	}];
}
