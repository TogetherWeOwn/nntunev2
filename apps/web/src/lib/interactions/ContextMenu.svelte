<script lang="ts">
	import { onMount, tick, untrack } from 'svelte';
	import { listener, type ListenerOwner } from '../listener/index.svelte.js';
	import { listen, stopListening } from './listen.js';
	import { inlineSingleActions, menuPosition, type MenuAction, type MenuRequest } from './context-menu.js';
	import ContextMenu from './ContextMenu.svelte';
	import { openedBy } from './opened-by.js';

	let { request, onclose, onactivate, submenu = false, opener }: {
		request: MenuRequest;
		onclose: () => void;
		onactivate?: () => void;
		submenu?: boolean;
		/** Of the menu that a submenu belongs to. */
		opener?: ReturnType<typeof openedBy>;
	} = $props();
	// A press is for whoever opened the menu. The page can miss that someone else has signed in since.
	const asOpener = untrack(() => opener) ?? openedBy();
	let menu: HTMLDivElement;
	let opening: MenuRequest;
	let originOwner: ListenerOwner | null = null;
	let active = $state(0);
	let ready = $state(false);
	let sheet = $state(false);
	let prefix = '';
	let typedAt = 0;
	let closed = false;
	let child = $state<MenuRequest | null>(null);
	let hovered: EventTarget | null = null;
	let hover: ReturnType<typeof setTimeout> | undefined;
	let menuScrollTop = 0;
	let history = $state<Array<{ request: MenuRequest; parentIndex: number }>>([]);
	let query = $state('');
	let search = $state<HTMLInputElement>();
	const current = $derived(history.at(-1)?.request ?? request);
	const shown = $derived.by(() => {
		const needle = query.trim().toLocaleLowerCase();
		const list = inlineSingleActions(current.actions);
		return current.search && needle ? list.filter((action) => action.pinned || action.label.toLocaleLowerCase().includes(needle)) : list;
	});
	const actions = $derived<MenuAction[]>(history.length ? [{ label: 'Back', run: back }, ...shown] : shown);

	function back() {
		const previous = history.at(-1);
		if (!previous) return;
		history = history.slice(0, -1);
		query = '';
		void focus(previous.parentIndex);
	}

	function openSubmenu(index: number) {
		clearTimeout(hover);
		if (closed) return;
		if (originOwner && !originOwner.ensureCurrent()) { finish(); return; }
		const action = actions[index];
		const invoker = menu.querySelectorAll<HTMLButtonElement>(':scope > button')[index];
		if (action?.disabled || !action?.children?.length || !invoker) return;
		active = index;
		const next = { label: action.label, actions: action.children, owner: originOwner, invoker, x: 0, y: 0, search: action.search };
		if (sheet) {
			history = [...history, { request: next, parentIndex: index }];
			query = '';
			void (next.search ? tick().then(() => search?.focus()) : focus(0));
		} else child = next;
	}

	function hoverItem(event: PointerEvent, index: number) {
		// A viewport pan can move a sibling under a stationary mouse.
		// Wait for a pointer move before treating that as hover intent.
		if (event.pointerType !== 'mouse' || hovered === event.currentTarget) return;
		hovered = event.currentTarget;
		clearTimeout(hover);
		if (child?.invoker !== hovered) dismissSubmenu();
		if (!actions[index].disabled && actions[index].children) hover = setTimeout(() => openSubmenu(index), 300);
	}

	function leaveItem(event: PointerEvent) {
		if (event.pointerType !== 'mouse' || hovered !== event.currentTarget) return;
		hovered = null;
		clearTimeout(hover);
	}

	function dismissSubmenu() {
		if (child && menu.contains(document.activeElement) && document.activeElement?.closest('[role="menu"]') !== menu) {
			child.invoker.focus({ preventScroll: true });
		}
		child = null;
	}

	function finish() {
		if (onactivate) onactivate();
		else close();
	}

	function activate(action: MenuAction, index: number) {
		if (action.disabled) return;
		if (history.length && index === 0) { back(); return; }
		if (action.children) openSubmenu(index);
		else {
			if (originOwner && !originOwner.ensureCurrent()) { finish(); return; }
			finish();
			if (action.atOnce) action.run();
			else void asOpener(action.run);
		}
	}

	function close(restore = true) {
		if (closed) return;
		closed = true;
		clearTimeout(hover);
		const invoker = opening.invoker;
		onclose();
		if (restore && invoker.isConnected) invoker.focus({ preventScroll: true });
	}

	function place() {
		const viewport = window.visualViewport;
		const width = viewport?.width ?? document.documentElement.clientWidth;
		const height = viewport?.height ?? document.documentElement.clientHeight;
		const offsetX = viewport?.offsetLeft ?? 0;
		const offsetY = viewport?.offsetTop ?? 0;
		menu.style.setProperty('--menu-viewport-width', `${width}px`);
		menu.style.setProperty('--menu-viewport-height', `${height}px`);
		if (sheet) {
			menu.style.left = `${offsetX}px`;
			menu.style.top = `${offsetY + height}px`;
			return;
		}

		const rect = menu.getBoundingClientRect();
		let point;
		if (submenu) {
			const anchor = opening.invoker.getBoundingClientRect();
			const right = anchor.right - offsetX;
			const x = right + rect.width > width ? anchor.left - offsetX - rect.width : right;
			point = {
				left: Math.max(0, Math.min(x, width - rect.width)),
				top: Math.max(0, Math.min(anchor.top - offsetY, height - rect.height))
			};
		} else {
			point = menuPosition(opening.x - offsetX, opening.y - offsetY, rect.width, rect.height, width, height);
		}
		menu.style.left = `${point.left + offsetX}px`;
		menu.style.top = `${point.top + offsetY}px`;
	}

	function reveal(item: HTMLButtonElement) {
		if (item.offsetTop < menu.scrollTop) menu.scrollTop = item.offsetTop;
		else if (item.offsetTop + item.offsetHeight > menu.scrollTop + menu.clientHeight) {
			menu.scrollTop = item.offsetTop + item.offsetHeight - menu.clientHeight;
		}
		menuScrollTop = menu.scrollTop;
	}

	async function focus(index: number) {
		clearTimeout(hover);
		child = null;
		active = index;
		await tick();
		if (closed) return;
		const item = menu.querySelectorAll<HTMLButtonElement>(':scope > button')[index];
		if (item) {
			item.focus({ preventScroll: true });
			reveal(item);
		}
	}

	function keydown(event: KeyboardEvent) {
		event.stopPropagation();
		const count = actions.length;
		const typing = event.target instanceof HTMLInputElement;
		if ((event.key === 'Escape' || event.key === 'ArrowLeft') && history.length) { event.preventDefault(); back(); }
		else if (event.key === 'Escape' || (event.key === 'ArrowLeft' && submenu)) { event.preventDefault(); close(); }
		else if (event.key === 'ArrowRight' && actions[active]?.children) { event.preventDefault(); openSubmenu(active); }
		else if (event.key === 'Tab') { finish(); }
		else if (typing && (event.key === 'ArrowDown' || event.key === 'ArrowUp')) {
			event.preventDefault();
			void focus(event.key === 'ArrowDown' ? 0 : count - 1);
		} else if (typing) {}
		else if (['ArrowDown', 'ArrowUp', 'Home', 'End'].includes(event.key)) {
			event.preventDefault();
			void focus(event.key === 'Home' ? 0 : event.key === 'End' ? count - 1 :
				(active + (event.key === 'ArrowDown' ? 1 : count - 1)) % count);
		} else if (event.key.length === 1 && !event.ctrlKey && !event.metaKey && !event.altKey && event.key !== ' ') {
			event.preventDefault();
			const now = Date.now();
			prefix = (now - typedAt > 500 ? '' : prefix) + event.key.toLocaleLowerCase();
			typedAt = now;
			const index = actions.findIndex((action) => !action.disabled && action.label.toLocaleLowerCase().startsWith(prefix));
			if (index >= 0) void focus(index);
		}
	}

	onMount(() => {
		opening = request;
		originOwner = request.owner !== undefined ? request.owner : untrack(() => listener.current);
		const offSwitch = listener.onSwitch((reason) => {
			if (reason !== 'expired') close(false);
		});
		const { invoker, fallbackFocus } = opening;
		sheet = !submenu && window.matchMedia('(max-width: 767px) and (pointer: coarse)').matches;
		menu.showPopover();
		place();
		ready = true;
		const initial = request.initialIndex;
		const firstEnabled = initial !== undefined && actions[initial] && !actions[initial].disabled
			? initial : actions.findIndex((action) => !action.disabled);
		// The popover shows on the next flush, and a hidden input cannot take focus.
		if (request.search) void tick().then(() => search?.focus({ preventScroll: true }));
		else void focus(Math.max(0, firstEnabled));
		const outside = (event: MouseEvent) => {
			if (!event.composedPath().includes(menu)) close();
		};
		const focusOutside = (event: FocusEvent) => {
			if (event.target instanceof Node && !menu.contains(event.target)) close(false);
		};
		const scrolled = (node: Node) => node instanceof Element ? `${node.scrollLeft},${node.scrollTop}` : `${window.scrollX},${window.scrollY}`;
		const opened = new Map<Node, string>([[document, scrolled(document)]]);
		const anchor = invoker.getBoundingClientRect();
		for (let node = invoker.parentElement; node; node = node.parentElement) opened.set(node, scrolled(node));
		const scroll = (event: Event) => {
			const current = invoker.getBoundingClientRect();
			if (!invoker.isConnected || (current.width === 0 && current.height === 0)) {
				close();
				return;
			}
			if (event.target instanceof Node && menu.contains(event.target)) {
				if (event.target === menu && menu.scrollTop !== menuScrollTop) {
					menuScrollTop = menu.scrollTop;
					dismissSubmenu();
				}
				return;
			}
			// A click can scroll its invoker before this listener mounts, with
			// delivery deferred until the next frame. That is not a new scroll.
			if (event.target instanceof Node && opened.has(event.target)) {
				const position = scrolled(event.target);
				if (opened.get(event.target) === position) return;
				// Scroll anchoring can compensate for a layout shift above the
				// invoker, with up to a pixel of rounding in its position.
				if (Math.abs(current.left - anchor.left) < 1 && Math.abs(current.bottom - anchor.bottom) < 1) {
					opened.set(event.target, position);
					return;
				}
			}
			close();
		};
		const resize = () => {
			place();
			const item = child?.invoker ?? document.activeElement;
			if (item instanceof HTMLButtonElement && item.parentElement === menu) reveal(item);
			else menuScrollTop = menu.scrollTop;
		};
		const listeners = [listen(window, 'resize', resize)];
		const openingClick = setTimeout(() => {
			if (!submenu && !closed) listeners.push(listen(document, 'click', outside));
		}, 0);
		if (!submenu) {
			listeners.push(listen(document, 'focusin', focusOutside), listen(window, 'scroll', scroll, true));
			// Its names and songs belong to the account it was opened for.
			const session = originOwner;
			if (session) listeners.push(listen(session.signal, 'abort', () => close()));
		}
		if (window.visualViewport) {
			listeners.push(listen(window.visualViewport, 'resize', resize), listen(window.visualViewport, 'scroll', place));
		}
		return () => {
			offSwitch();
			if (!submenu && !closed && (menu.contains(document.activeElement) || document.activeElement === document.body)) {
				void tick().then(() => {
					if (document.activeElement !== document.body && document.activeElement?.isConnected) return;
					if (invoker.isConnected) invoker.focus({ preventScroll: true });
					else fallbackFocus?.();
				});
			}
			clearTimeout(hover);
			clearTimeout(openingClick);
			stopListening(listeners);
		};
	});
</script>

<div
	bind:this={menu}
	popover="manual"
	role="menu"
	aria-label={current.label}
	tabindex="-1"
	data-testid="track-context-menu"
	class:sheet
	style:visibility={ready ? 'visible' : 'hidden'}
	onkeydown={keydown}
>
	{#if current.search}
		<input bind:this={search} bind:value={query} type="search" class="search" placeholder={current.search} aria-label={current.search} autocomplete="off"
			oninput={() => (active = 0)} />
	{/if}
	{#each actions as action, index}
		<button
			type="button"
			role={action.checked === undefined ? 'menuitem' : 'menuitemcheckbox'}
			aria-checked={action.checked}
			aria-disabled={action.disabled || undefined}
			aria-label={action.hint ? `${action.label}, ${action.hint.toLocaleLowerCase()}` : undefined}
			aria-haspopup={action.children ? 'menu' : undefined}
			aria-expanded={action.children ? child?.label === action.label : undefined}
			tabindex={active === index && !child ? 0 : -1}
			class:destructive={action.destructive}
			onfocus={() => (active = index)}
			onpointermove={(event) => hoverItem(event, index)}
			onpointerleave={leaveItem}
			onclick={() => activate(action, index)}
		>
			{action.label}{#if action.checked}<span aria-hidden="true"> ✓</span>{/if}{#if action.children}<span class="more-sub" aria-hidden="true">▸</span>{/if}
			{#if action.hint}<span class="hint">{action.hint}</span>{/if}
		</button>
	{/each}
	{#if child}
		{#key child}
			<ContextMenu request={child} submenu opener={asOpener} onclose={() => (child = null)} onactivate={finish} />
		{/key}
	{/if}
</div>

<style>
	[role='menu'] {
		position: fixed;
		inset: auto;
		margin: 0;
		padding: var(--nt-space-1);
		width: max-content;
		min-width: min(200px, var(--menu-viewport-width, 100vw));
		max-width: var(--menu-viewport-width, 100vw);
		max-height: min(80dvh, calc(var(--menu-viewport-height, 100dvh) * .8));
		overflow-y: auto;
		box-sizing: border-box;
		border: 1px solid var(--nt-border);
		border-radius: var(--nt-radius);
		background: var(--nt-bg-raised);
		color: var(--nt-fg);
	}
	[role='menu'] button {
		display: block;
		width: 100%;
		min-height: 40px;
		padding: var(--nt-space-2) var(--nt-space-3);
		border: 0;
		background: transparent;
		color: inherit;
		font: inherit;
		text-align: start;
		overflow-wrap: anywhere;
		cursor: pointer;
	}
	[role='menu'] button:not([aria-disabled='true']):hover, [role='menu'] button:not([aria-disabled='true']):focus-visible { background: var(--nt-border); }
	[role='menu'] button:focus-visible { outline: 2px solid var(--nt-accent); outline-offset: -2px; }
	.search { display: block; box-sizing: border-box; inline-size: 100%; min-block-size: 36px; margin-block-end: var(--nt-space-1); padding: var(--nt-space-1) var(--nt-space-3); border: 1px solid var(--nt-border); border-radius: var(--nt-radius); background: transparent; color: inherit; font: inherit; }
	.search:focus-visible { outline: 2px solid var(--nt-accent); outline-offset: -2px; }
	.destructive { color: var(--nt-bad); }
	[role='menu'] button[aria-disabled='true'], .hint { color: var(--nt-fg-muted); }
	[role='menu'] button[aria-disabled='true'] { cursor: default; }
	.hint { display: block; }
	.more-sub { margin-inline-start: 0.5em; }
	.sheet {
		width: var(--menu-viewport-width, 100vw);
		transform: translateY(-100%);
		border-radius: var(--nt-radius) var(--nt-radius) 0 0;
	}
	@media (pointer: coarse) { [role='menu'] button { min-height: 48px; } }
</style>
