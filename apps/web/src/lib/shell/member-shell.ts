// What member routes add to the shell. The root layout imports this lazily and only off the public
// routes, so signed-out pages (/, /login) do not download the message catalogues. Evaluating it
// starts the app-lifetime listeners, which is why it must never run during SSR.
import { install } from './install.svelte.js';
import { preferences } from '../settings/preferences.svelte.js';

export { default as AccountMenuItems } from './AccountMenuItems.svelte';

preferences.load();
install.listen();

// Back and forward enablement for the top bar. Browsers without the Navigation API cannot tell,
// so both stay enabled there.
export function trackHistory(set: (canGoBack: boolean, canGoForward: boolean) => void): () => void {
	const entries = 'navigation' in window ? (window.navigation as Navigation) : undefined;
	const read = () => set(entries?.canGoBack ?? true, entries?.canGoForward ?? true);
	read();
	entries?.addEventListener('currententrychange', read);
	return () => entries?.removeEventListener('currententrychange', read);
}

const MENU_ITEMS = '[role^="menuitem"]:not([disabled])';

export function focusFirstMenuItem(menuId: string): void {
	document.getElementById(menuId)?.querySelector<HTMLElement>(MENU_ITEMS)?.focus();
}

// Arrow keys travel between items within the open menu; the menu keeps the roles, so traversal
// must not depend on Tab order.
export function moveMenuFocus(event: KeyboardEvent): void {
	if (event.key !== 'ArrowDown' && event.key !== 'ArrowUp') return;
	const root = (event.currentTarget as HTMLElement).closest('[data-menu-root]');
	const items = root ? [...root.querySelectorAll<HTMLElement>(MENU_ITEMS)] : [];
	if (items.length === 0) return;
	event.preventDefault();
	const active = document.activeElement as HTMLElement | null;
	const at = active ? items.indexOf(active) : -1;
	const next =
		event.key === 'ArrowDown'
			? items[(at + 1) % items.length]
			: items[(at - 1 + items.length) % items.length];
	next?.focus();
}
export { default as WhatsNew } from './WhatsNewLoader.svelte';
