type Events = HTMLElementEventMap & DocumentEventMap & WindowEventMap;

export function listen<K extends keyof Events>(
	target: EventTarget,
	type: K,
	handler: (event: Events[K]) => void,
	capture = false
): () => void {
	const listener = handler as EventListener;
	target.addEventListener(type, listener, capture);
	return () => target.removeEventListener(type, listener, capture);
}

export function stopListening(listeners: Array<() => void>): void {
	for (const stop of listeners) stop();
}
