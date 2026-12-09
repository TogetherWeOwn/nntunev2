/**
 * Hosts the mini player in its own small window: a Document Picture-in-Picture
 * window where the browser has one, otherwise a small popup. Opening never
 * throws; it answers false when no window could be made.
 */

type DocumentPip = { requestWindow(options?: { width?: number; height?: number }): Promise<Window> };

const POPUP_NAME = 'nntune-mini-player';
const SIZE = { width: 380, height: 250 };
const APPEARANCE = 'data-appearance';

function documentPip(): DocumentPip | undefined {
	return (globalThis as { documentPictureInPicture?: DocumentPip }).documentPictureInPicture;
}

/** Document Picture-in-Picture anywhere, or a popup on a device with a mouse; phones and tablets get neither. */
export function miniPlayerSupported(): boolean {
	if (typeof window === 'undefined') return false;
	return !!documentPip() || (typeof matchMedia === 'function' && matchMedia('(pointer: fine)').matches);
}

function copyStyles(from: Document, to: Document): void {
	for (const sheet of Array.from(from.styleSheets)) {
		if (sheet.href) {
			const link = to.createElement('link');
			link.rel = 'stylesheet';
			link.href = sheet.href;
			to.head.append(link);
			continue;
		}
		try {
			const style = to.createElement('style');
			style.textContent = Array.from(sheet.cssRules, (rule) => rule.cssText).join('\n');
			to.head.append(style);
		} catch { /* A sheet that cannot be read stays behind. */ }
	}
}

function mirrorAppearance(from: Document, to: Document): () => void {
	const apply = () => {
		const value = from.documentElement.getAttribute(APPEARANCE);
		if (value === null) to.documentElement.removeAttribute(APPEARANCE);
		else to.documentElement.setAttribute(APPEARANCE, value);
	};
	apply();
	const observer = new MutationObserver(apply);
	observer.observe(from.documentElement, { attributes: true, attributeFilter: [APPEARANCE] });
	return () => observer.disconnect();
}

async function requestWindow(): Promise<Window | null> {
	const pip = documentPip();
	if (pip) {
		try { return await pip.requestWindow(SIZE); } catch { /* Fall back to a popup. */ }
	}
	try {
		return window.open('', POPUP_NAME, `popup,width=${SIZE.width},height=${SIZE.height}`);
	} catch { return null; }
}

export interface MiniPlayerHost {
	/** Opens the window, or focuses it when it is already open. Resolves false when none could open. */
	open(): Promise<boolean>;
	close(): void;
	destroy(): void;
}

/**
 * `mount` draws into the new window's root element and returns how to take it
 * down. `onchange` reports every open/closed transition.
 */
export function createMiniPlayerHost(
	mount: (root: HTMLElement, target: Window) => () => void,
	onchange: (open: boolean) => void
): MiniPlayerHost {
	let active: { win: Window; teardown: () => void } | undefined;
	let opening: Promise<boolean> | undefined;
	let destroyed = false;

	function release(): void {
		const current = active;
		if (!current) return;
		active = undefined;
		current.teardown();
		onchange(false);
	}

	async function create(): Promise<boolean> {
		const win = await requestWindow();
		if (!win) return false;
		if (destroyed) {
			try { win.close(); } catch { /* Nothing left to close. */ }
			return false;
		}
		try {
			const { document: doc } = win;
			doc.title = 'NNTune mini player';
			doc.documentElement.lang = document.documentElement.lang || 'en';
			if (!doc.head.querySelector('meta[name="viewport"]')) {
				const meta = doc.createElement('meta');
				meta.name = 'viewport';
				meta.content = 'width=device-width, initial-scale=1';
				doc.head.append(meta);
			}
			copyStyles(document, doc);
			const stopMirroring = mirrorAppearance(document, doc);
			doc.body.replaceChildren();
			doc.body.style.cssText = 'margin:0;background:var(--nt-shell-page);color:var(--nt-fg);font-family:var(--nt-font)';
			const root = doc.createElement('div');
			doc.body.append(root);
			const unmount = mount(root, win);
			const teardown = () => {
				win.removeEventListener('pagehide', release);
				window.removeEventListener('pagehide', release);
				stopMirroring();
				try { unmount(); } catch { /* The window is already gone. */ }
				try { if (!win.closed) win.close(); } catch { /* Closing is best effort. */ }
			};
			win.addEventListener('pagehide', release);
			window.addEventListener('pagehide', release);
			active = { win, teardown };
			onchange(true);
			return true;
		} catch {
			try { win.close(); } catch { /* Nothing left to close. */ }
			return false;
		}
	}

	return {
		async open() {
			if (destroyed) return false;
			if (active && !active.win.closed) {
				try { active.win.focus(); } catch { /* Focus is a hint. */ }
				return true;
			}
			release();
			return (opening ??= create().finally(() => { opening = undefined; }));
		},
		close: release,
		destroy() {
			destroyed = true;
			release();
		}
	};
}
