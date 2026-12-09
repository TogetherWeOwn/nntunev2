import { goto } from '$app/navigation';
import { PUBLIC_API_BASE_URL } from '$app/env/public';
import { ApiClient } from '#lib/api/client.js';
import type { CatalogueSuggestion } from '#lib/catalogue/client.js';
import { captureAuthFence } from '#lib/auth-fence.js';
import { catalogueVisibility } from '#lib/settings/catalogue-visibility.svelte.js';

const href = (item: CatalogueSuggestion) =>
	item.kind !== 'track' ? `/${item.kind}/${item.mbid}`
		: item.album_mbid ? `/album/${item.album_mbid}` : `/search?${new URLSearchParams({ q: item.title })}`;

/** Wires the WAI-ARIA combobox behaviour onto SearchBox's input and listbox. Lazy: it is
 * kept out of every route's first load, and suggestions are optional (Enter still searches). */
export function attachTypeahead(input: HTMLInputElement, list: HTMLElement, status: HTMLElement, onpick?: () => void) {
	let items: CatalogueSuggestion[] = [];
	let active = -1;
	let request: AbortController | undefined;

	const mark = (index: number) => {
		active = index;
		[...list.children].forEach((option, i) => option.setAttribute('aria-selected', String(i === index)));
		if (index < 0) input.removeAttribute('aria-activedescendant');
		else input.setAttribute('aria-activedescendant', list.children[index].id);
	};
	const show = (open: boolean) => {
		list.hidden = !open;
		input.setAttribute('aria-expanded', String(open));
		status.textContent = open ? `${items.length} suggestions available` : '';
		mark(-1);
	};
	const close = () => {
		request?.abort();
		show(false);
		// Rows belong to the text they were fetched for; ArrowDown must not bring them back.
		items = [];
		list.replaceChildren();
	};
	function pick(item: CatalogueSuggestion) {
		close();
		onpick?.();
		void goto(href(item));
	}
	function render(found: CatalogueSuggestion[]) {
		items = found;
		list.replaceChildren(...found.map((item, i) => {
			const option = document.createElement('li');
			option.id = `${list.id}-${i}`;
			option.setAttribute('role', 'option');
			// Keep focus in the input while the pointer picks.
			option.onpointerdown = (event) => event.preventDefault();
			option.onclick = () => pick(item);
			const [title, subtitle] = [item.title, item.subtitle].map((text) => Object.assign(document.createElement('span'), { textContent: text }));
			option.append(title, subtitle);
			return option;
		}));
		show(found.length > 0);
	}

	async function load(q: string, signal: AbortSignal) {
		try {
			const owner = await captureAuthFence();
			if (!owner || signal.aborted) return;
			const client = new ApiClient({ baseUrl: PUBLIC_API_BASE_URL, session: { owner } });
			const playableOnly = await catalogueVisibility.playableOnly();
			if (signal.aborted) return;
			const { items } = await client.get<{ items?: CatalogueSuggestion[] }>(`/v1/search/suggest?${new URLSearchParams({ q, ...(playableOnly && { playable: '1' }) })}`, undefined, signal);
			if (!signal.aborted) render(Array.isArray(items) ? items.filter((item) => typeof item?.mbid === 'string' && typeof item.title === 'string' && !(playableOnly && item.available === false)) : []);
		} catch {
			if (!signal.aborted) close();
		}
	}

	function keydown(event: KeyboardEvent) {
		const open = !list.hidden;
		if (event.key === 'Escape' && open) {
			event.preventDefault();
			close();
		} else if ((event.key === 'ArrowDown' || event.key === 'ArrowUp') && items.length) {
			event.preventDefault();
			const step = event.key === 'ArrowDown' ? 1 : -1;
			if (!open) show(true);
			mark(active >= 0 ? (active + step + items.length) % items.length : step > 0 ? 0 : items.length - 1);
		} else if (event.key === 'Enter' && open && active >= 0) {
			event.preventDefault();
			pick(items[active]);
		} else if (event.key === 'Enter') {
			close();
		}
	}
	input.addEventListener('keydown', keydown);
	input.addEventListener('blur', close);

	return {
		/** Call after every edit. No debounce: a wait would add to the last key's latency. The open
		 * list stays up until the new rows replace it. */
		schedule() {
			const q = input.value.trim().replace(/\s+/g, ' ');
			if ([...q].length < 2) return close();
			request?.abort();
			mark(-1);
			void load(q, (request = new AbortController()).signal);
		},
		destroy() {
			close();
			input.removeEventListener('keydown', keydown);
			input.removeEventListener('blur', close);
		}
	};
}
