import { goto } from '$app/navigation';
import { page } from '$app/state';
import { untrack } from 'svelte';

const SEARCH_DEBOUNCE_MS = 200;
export const SEARCH_BOX_ID = 'nt-search';

export const searchBox = $state({ text: '' });
let timer: ReturnType<typeof setTimeout> | undefined;

const appliedQuery = () => (page.url.pathname === '/search' ? (page.url.searchParams.get('q') ?? '').trim() : '');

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

export function cancelPending() {
	clearTimeout(timer);
	timer = undefined;
}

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

export function submit() {
	void apply(true).then(focusMain);
}

export function syncFromUrl() {
	const q = appliedQuery();
	untrack(() => { if (!timer && q !== searchBox.text.trim()) searchBox.text = q; });
}

export const focusSearchBox = () => document.getElementById(SEARCH_BOX_ID)?.focus();
