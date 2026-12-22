import { goto } from '$app/navigation';
import { navigating } from '$app/state';
import { heldAccountSession } from '../auth-fence.js';
import { playlistHref } from './playlist-menu.js';

/** Opens the library from the page of a playlist that is gone, unless the member is leaving it already or another account signs in. */
export const leavePlaylist = (id: string) => async () => {
	const session = heldAccountSession();
	await navigating.complete?.catch(() => {});
	if (!session?.isCurrent() || location.pathname !== playlistHref(id)) return;
	// SvelteKit cannot cancel a navigation, so one that stays on this page takes its place.
	const stay = () => void goto(location.href, { shallow: true, replace: true });
	session.signal.addEventListener('abort', stay, { once: true });
	await goto('/library');
	session.signal.removeEventListener('abort', stay);
};
