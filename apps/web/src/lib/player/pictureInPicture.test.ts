import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { createMiniPlayerHost, miniPlayerSupported } from './pictureInPicture.js';

function fakeWindow() {
	const listeners = new Map<string, () => void>();
	const doc = {
		title: '',
		documentElement: { lang: '', setAttribute: vi.fn(), removeAttribute: vi.fn() },
		head: { querySelector: () => null, append: vi.fn() },
		body: { replaceChildren: vi.fn(), append: vi.fn(), style: { cssText: '' } },
		createElement: () => ({})
	};
	return {
		closed: false,
		document: doc,
		focus: vi.fn(),
		close: vi.fn(function (this: { closed: boolean }) { this.closed = true; }),
		addEventListener: (type: string, listener: () => void) => listeners.set(type, listener),
		removeEventListener: (type: string) => listeners.delete(type),
		fire: (type: string) => listeners.get(type)?.()
	};
}

beforeEach(() => {
	vi.stubGlobal('document', {
		styleSheets: [],
		documentElement: { lang: 'en', getAttribute: () => 'dark' }
	});
	vi.stubGlobal('MutationObserver', class { observe() {} disconnect() {} });
});
afterEach(() => vi.unstubAllGlobals());

function fakeOpener(open: () => unknown) {
	const listeners = new Map<string, () => void>();
	return {
		open,
		addEventListener: (type: string, listener: () => void) => listeners.set(type, listener),
		removeEventListener: (type: string) => listeners.delete(type),
		fire: (type: string) => listeners.get(type)?.()
	};
}

function setup(opener: () => unknown) {
	const page = fakeOpener(opener);
	vi.stubGlobal('window', page);
	const mount = vi.fn(() => vi.fn());
	const changes: boolean[] = [];
	return { mount, changes, page, host: createMiniPlayerHost(mount, (open) => changes.push(open)) };
}

it('opens a popup when Document Picture-in-Picture is missing and focuses it the second time', async () => {
	const win = fakeWindow();
	const open = vi.fn(() => win);
	const { host, mount, changes } = setup(open);
	expect(await host.open()).toBe(true);
	expect(await host.open()).toBe(true);
	expect(open).toHaveBeenCalledTimes(1);
	expect(mount).toHaveBeenCalledTimes(1);
	expect(win.focus).toHaveBeenCalled();
	expect(win.document.documentElement.setAttribute).toHaveBeenCalledWith('data-appearance', 'dark');
	expect(changes).toEqual([true]);
});

it('uses the Picture-in-Picture window when the browser has one', async () => {
	const win = fakeWindow();
	vi.stubGlobal('documentPictureInPicture', { requestWindow: vi.fn(async () => win) });
	const { host } = setup(() => { throw new Error('unused'); });
	expect(await host.open()).toBe(true);
	expect(win.document.title).toBe('NNTune mini player');
});

it('answers false instead of throwing when no window can open', async () => {
	vi.stubGlobal('documentPictureInPicture', { requestWindow: async () => { throw new Error('denied'); } });
	const blocked = setup(() => null);
	expect(await blocked.host.open()).toBe(false);
	const throwing = setup(() => { throw new Error('blocked'); });
	expect(await throwing.host.open()).toBe(false);
	expect(throwing.changes).toEqual([]);
});

it('cleans up when the window closes itself and when the player is destroyed', async () => {
	const win = fakeWindow();
	const { host, changes } = setup(() => win);
	await host.open();
	win.fire('pagehide');
	expect(changes).toEqual([true, false]);
	expect(win.close).toHaveBeenCalled();
	const second = fakeWindow();
	const again = setup(() => second);
	await again.host.open();
	again.host.destroy();
	expect(second.close).toHaveBeenCalled();
	expect(await again.host.open()).toBe(false);
});

it('opens one window when asked twice before the first is ready', async () => {
	const win = fakeWindow();
	const open = vi.fn(() => win);
	const { host } = setup(open);
	await Promise.all([host.open(), host.open()]);
	expect(open).toHaveBeenCalledTimes(1);
});

it('closes the window when the page that opened it goes away', async () => {
	const win = fakeWindow();
	const { host, page, changes } = setup(() => win);
	await host.open();
	page.fire('pagehide');
	expect(win.close).toHaveBeenCalled();
	expect(changes).toEqual([true, false]);
});

it('offers the mini player with Picture-in-Picture or a mouse, and nowhere else', () => {
	vi.stubGlobal('window', {});
	vi.stubGlobal('matchMedia', () => ({ matches: false }));
	expect(miniPlayerSupported()).toBe(false);
	vi.stubGlobal('matchMedia', (query: string) => ({ matches: query === '(pointer: fine)' }));
	expect(miniPlayerSupported()).toBe(true);
	vi.stubGlobal('matchMedia', () => ({ matches: false }));
	vi.stubGlobal('documentPictureInPicture', { requestWindow: vi.fn() });
	expect(miniPlayerSupported()).toBe(true);
});
