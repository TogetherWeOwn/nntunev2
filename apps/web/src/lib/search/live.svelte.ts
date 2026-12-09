import { goto } from '$app/navigation';
import { page } from '$app/state';
import { untrack } from 'svelte';

/** Typing settles for this long before the results page follows the box */
const SEARCH_DEBOUNCE_MS = 200;
export const SEARCH_BOX_ID = 'nt-search';

/** The top bar's text. The applied query lives in the URL; the box can run ahead of it while typing. */
export const searchBox = $state({ text: '' });
let timer: ReturnType<typeof setTimeout> | undefined;

const appliedQuery = () => (page.url.pathname === '/search' ? (page.url.searchParams.get('q') ?? '').trim() : '');

/** A search session is one history entry: the first query pushes, every later edit replaces it. */
async function apply(force = false) {
	cancelPending();
	const q = searchBox.text.trim();
	const current = appliedQuery();
	if (q === current && (!force || page.url.pathname === '/search')) return;
	const type = page.url.pathname === '/search' && q ? page.url.searchParams.get('type') : null;
	await goto(q ? `/search?${new URLSearchParams({ q, ...(type && { type }) })}` : '/search', { replace: current !== '', reset: false });
	document.querySelector('main')?.scrollTo({ top: 0 });
	window.scrollTo({ top: 0 });
}

export function typed() {
	clearTimeout(timer);
	timer = setTimeout(() => void apply(), SEARCH_DEBOUNCE_MS);
}

/** A navigation the box did not start (a result, a link, Back) wins over a pending keystroke. */
export function cancelPending() {
	clearTimeout(timer);
	timer = undefined;
}

/** Empties the box only: the results and the URL stay until the next keystroke. */
export function clearBox() {
	cancelPending();
	searchBox.text = '';
}

export function focusMain() {
	const main = document.querySelector('main');
	if (!main) return;
	if (!main.hasAttribute('tabindex')) main.setAttribute('tabindex', '-1');
	main.focus();
}

/** Enter: apply what is typed now, then hand focus to the results. */
export function submit() {
	void apply(true).then(focusMain);
}

/** Back, Forward, a chip or a link: the box shows the query of the page it landed on. */
export function syncFromUrl() {
	const q = appliedQuery();
	// Only a URL change refills the box; emptying it by hand must not bring the query back.
	untrack(() => { if (!timer && q !== searchBox.text.trim()) searchBox.text = q; });
}

export const focusSearchBox = () => document.getElementById(SEARCH_BOX_ID)?.focus();
