/**
 * Call right before a redirect. The browser can ask first, because an edit has no answer yet, and the listener can stay.
 * `stayed` then runs once that question is over. It also runs after Leave, while the next page is still on its way: no browser tells the two apart.
 */
export function onStay(stayed: () => void) {
	// Another listener may be the one that asks, and it can come after this one. A timer runs once all have had their turn and the question is over.
	window.addEventListener('beforeunload', (event) => setTimeout(() => { if (event.defaultPrevented) stayed(); }), { once: true });
}
