import { install } from './install.svelte.js';
import { listener } from '../listener/index.svelte.js';
import { preferences } from '../settings/preferences.svelte.js';

export { default as AccountMenuItems } from './AccountMenuItems.svelte';

preferences.load();
install.listen();
function resumeIfPending(fromStorage = false): void {
	try {
		if (window.localStorage.getItem('nntune.auth.pending-signout.v1')) {
			void import('./resume-sign-out.js')
				.then(({ resumePendingSignOut }) => resumePendingSignOut(fromStorage ? { fromStorage: true } : undefined))
				.catch(() => {});
		}
	} catch {}
}
if (typeof window !== 'undefined') {
	resumeIfPending();
	window.addEventListener('storage', ({ key }) => {
		if (key === null || key === 'nntune.auth.pending-signout.v1' || key === 'nntune.auth.generation.v1') {
			setTimeout(() => resumeIfPending(true), 50);
		}
	});
}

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
export function onAuthBoundary(clear: () => void): () => void {
	return listener.onSwitch((reason) => {
		if (reason === 'stale') clear();
	});
}

export { default as WhatsNew } from './WhatsNewLoader.svelte';
