<script lang="ts">
	import { tick, untrack } from 'svelte';
	import type { Snippet } from 'svelte';
	import { afterNavigate, goto, snapshot } from '$app/navigation';
	import { page } from '$app/state';
	import favicon from '#lib/assets/favicon.svg';
	import { onPaywall } from '#lib/billing/paywall-bus.js';
	import type { PaywallModel } from '#lib/billing/planLimit.js';
	import {
		notifyLocalAuthTransition,
		subscribeLocalAuthTransition
	} from '#lib/auth-transition.js';
	import { LIBRARY_AUTH_TRANSITION_KEY, LIBRARY_FAVORITES_KEY } from '#lib/library/storage-keys.js';
	import {
		clearToasts,
		onToasts,
		pushToast,
		showRequestReference,
		type Toast
	} from '#lib/shell/toasts.js';
	import { onRightPanel } from '#lib/shell/right-panel.js';
	import type { Appearance } from '#lib/shell/appearance.js';
	import { isPublicPath } from '#lib/shell/public-routes.js';
	import Brand from '#lib/shell/Brand.svelte';
	import '../app.css';
	import '#lib/shell/public.css';
	import type { LayoutProps } from './$types';

	let { children, data }: LayoutProps = $props();

	// SvelteKit captures this with the outgoing history entry, including on reload.
	let shareEntryOwner: string | undefined;
	if (typeof window !== 'undefined') {
		snapshot({
			id: 'library-share-owner',
			capture: () => shareEntryOwner,
			restore: (owner) => { shareEntryOwner = owner; },
			reset: () => { shareEntryOwner = undefined; }
		});
	}

	function claimShareEntry(libraryShareOwner: string, restoredQueue: boolean): boolean {
		// Existing history entries may still carry the marker in page.state.
		const previous = shareEntryOwner ?? page.state.libraryShareOwner;
		if (previous === libraryShareOwner) return false;
		shareEntryOwner = libraryShareOwner;
		return !previous || !restoredQueue;
	}

	// Device-local appearance choice. Only the raw validated enum is ever
	// stored — no identity, no backend contact. Missing, malformed or
	// unreadable storage means Dark; System is an explicit choice that
	// follows the OS.
	const APPEARANCE_KEY = 'nntune:appearance:v1';
	const APPEARANCE_ATTRIBUTE = 'data-appearance';

	let appearance = $state<Appearance>('dark');
	let systemDark = $state(true);

	function readStoredAppearance(): Appearance {
		try {
			const raw = window.localStorage.getItem(APPEARANCE_KEY);
			return raw === 'light' || raw === 'system' ? raw : 'dark';
		} catch {
			return 'dark';
		}
	}

	function applyAppearance(value: Appearance): void {
		if (value === 'system') {
			document.documentElement.removeAttribute(APPEARANCE_ATTRIBUTE);
		} else {
			document.documentElement.setAttribute(APPEARANCE_ATTRIBUTE, value);
		}
	}

	function onAppearanceChange(event: Event): void {
		chooseAppearance((event.currentTarget as HTMLSelectElement).value as Appearance);
	}

	function chooseAppearance(value: Appearance): void {
		appearance = value;
		applyAppearance(value);
		try {
			window.localStorage.setItem(APPEARANCE_KEY, value);
		} catch {
			// Storage refused: the in-memory choice still applies for this
			// session; the next load falls back to Dark.
		}
	}

	$effect(() => {
		// Client-only ($effect never runs during SSR): restore the saved
		// choice over the server-rendered Dark default, then track OS
		// changes while System is selected. Exactly one media listener for
		// the layout's lifetime — choices and client navigations never add
		// more, and unmount removes it.
		const initial = readStoredAppearance();
		appearance = initial;
		applyAppearance(initial);
		const media = window.matchMedia('(prefers-color-scheme: dark)');
		const onChange = () => {
			systemDark = media.matches;
			if (untrack(() => appearance) === 'system') applyAppearance('system');
		};
		systemDark = media.matches;
		media.addEventListener('change', onChange);
		return () => media.removeEventListener('change', onChange);
	});

	// Hydration marker for browser tests ($effect never runs during SSR, and
	// effects flush only after the whole tree has attached its handlers).
	// Without it a test can click a server-rendered form before hydration and
	// trigger a native GET submit instead of the client handler. Carries no state.
	$effect(() => {
		document.documentElement.setAttribute('data-hydrated', '');
	});

	// Any 402/429 limit response from an API client lands here as a paywall
	// modal (upgrade CTA, not a dead-end toast). See planLimit.ts.
	let paywall = $state<PaywallModel | null>(null);
	// The dialog and the auth fence load with the first limit response.
	let PaywallModal = $state.raw<typeof import('#lib/billing/PaywallModal.svelte').default | null>(null);
	let pendingPaywall: PaywallModel | null = null;
	let fenceSubscribed = false;

	let lastFocused: HTMLElement | null = null;
	let opener: HTMLElement | null = null;
	let restoreAfterNavigation = false;

	$effect(() => {
		// Remember focus before an in-flight action disables its own control.
		const rememberFocus = (event: FocusEvent) => {
			if (event.target instanceof HTMLElement && event.target !== document.body && !event.target.closest('dialog')) {
				lastFocused = event.target;
			}
		};
		document.addEventListener('focusin', rememberFocus);
		const lifetime = new AbortController();
		const unsubscribe = onPaywall((model) => {
			pendingPaywall = model;
			// A limit belongs to the account that hit it: an invalidated or switched session drops the modal.
			// Both chunks are in hand before the dialog opens, so no invalidation is missed.
			void Promise.all([import('#lib/billing/PaywallModal.svelte'), import('#lib/auth-fence.js')]).then(([modal, fence]) => {
				if (lifetime.signal.aborted || pendingPaywall !== model) return;
				pendingPaywall = null;
				if (!fenceSubscribed) {
					fenceSubscribed = true;
					fence.subscribeAuthFenceInvalidation(closePaywall, lifetime.signal);
				}
				if (!untrack(() => paywall)) {
					const active = document.activeElement;
					opener = active instanceof HTMLElement && active !== document.body
						? active : lastFocused;
				}
				PaywallModal = modal.default;
				paywall = model;
			}, () => { pendingPaywall = null; });
		}, (dimension) => {
			if (!dimension || pendingPaywall?.dimension === dimension) pendingPaywall = null;
			if (!dimension || untrack(() => paywall)?.dimension === dimension) closePaywall();
		});
		return () => {
			document.removeEventListener('focusin', rememberFocus);
			lifetime.abort();
			unsubscribe();
		};
	});

	function restoreFocus() {
		if (opener?.isConnected && !opener.matches(':disabled, [inert]') && opener.getClientRects().length) {
			opener.focus();
			if (document.activeElement === opener) return;
		}
		const fallback = document.querySelector<HTMLElement>('main')
			?? document.querySelector<HTMLElement>('a[href], button:not(:disabled), input:not(:disabled)');
		if (fallback) {
			if (!fallback.hasAttribute('tabindex')) fallback.setAttribute('tabindex', '-1');
			fallback.focus();
		}
	}

	async function dismissPaywall(retry?: () => void, navigating = false) {
		paywall = null;
		restoreAfterNavigation = navigating;
		// Let Retry update the opener's disabled state before choosing a focus
		// target, rather than focusing a control that immediately disables.
		retry?.();
		await tick();
		if (paywall !== null) return; // A new limit response now owns focus.
		restoreFocus();
	}

	// Closing without a user action (auth boundary, withdrawal) unmounts the
	// dialog too, so focus goes back the same way it does on dismissal.
	function closePaywall(): void {
		if (untrack(() => paywall) !== null) void dismissPaywall();
	}

	// App shell (roadmap W10): a top bar, the Your Library pane and the main
	// view on desktop; a compact top bar, the main view, a mini-player and a
	// tab bar on narrow screens. Public routes (landing, auth, plans, demos) render
	// a slim public header instead — never the Primary landmark. Static
	// native links only: the shell never fetches, uploads or processes
	// anything by itself; the only request it can ever send is the sign-out
	// POST behind the account menu's Sign out control.
	const isPublicRoute = $derived(isPublicPath(page.route.id ?? page.url.pathname));
	let retainedPlayer = $state.raw<LayoutProps['data']['shellPlayer']>(null);
	const AppPlayer = $derived(data?.shellPlayer ?? retainedPlayer);
	$effect.pre(() => {
		// The shell owns the player lifetime. A member route can carry loader
		// data without a player, including navigation from a preload.
		if (isPublicRoute || page.route.id === null) retainedPlayer = null;
		else if (data?.shellPlayer) retainedPlayer = data.shellPlayer;
	});

	let playerOpener: string | undefined;
	let expandedFromOpener = false;

	// Keep the anchor's normal behavior for modified clicks and new tabs.
	function ordinaryLinkClick(event: MouseEvent): boolean {
		return !event.defaultPrevented && event.button === 0 && !event.altKey && !event.ctrlKey && !event.metaKey && !event.shiftKey;
	}

	function openNowPlaying(event: MouseEvent): void {
		if (!ordinaryLinkClick(event)) return;
		event.preventDefault();
		const link = event.currentTarget as HTMLElement;
		playerOpener = link.id || undefined;
		const lyrics = link.dataset.lyrics === undefined ? {} : { showLyrics: true as const };
		void goto('/now-playing', { state: { nowPlayingFromMini: true, ...lyrics } });
	}

	// Restore focus after Kit's own focus reset.
	afterNavigate((navigation) => {
		const returnToOpener = expandedFromOpener && 'delta' in navigation && navigation.delta === -1;
		expandedFromOpener = navigation.to?.route.id === '/now-playing' && page.state.nowPlayingFromMini === true;
		if (restoreAfterNavigation) {
			restoreAfterNavigation = false;
			restoreFocus();
		} else if (returnToOpener) {
			const opener = [
				playerOpener ? document.getElementById(playerOpener) : null,
				document.getElementById('nt-player-expand'),
				document.getElementById('nt-player-track')
			].find((link) => link?.getClientRects().length);
			opener?.focus({ preventScroll: true });
			// Auth teardown can remove both openers.
			if (document.activeElement !== opener) focusMain();
		}
	});

	// Shell display state, bridged from the shell stores into renderable
	// $state. Subscriptions live for the layout's lifetime.
	let toasts = $state<Toast[]>([]);
	let rightSnippet: Snippet | null = $state(null);

	// Undo closures and paywalls can belong to the previous account.
	// Drop them on auth transitions in this tab or another tab.
	function clearShellAtAuthBoundary(): void {
		clearToasts();
		closePaywall();
	}

	// A purge interrupted by a closed tab leaves a marker in session storage;
	// load the cache module only when one exists.
	$effect(() => {
		try {
			const marked = Object.keys(window.sessionStorage).some((key) => key.startsWith(`${LIBRARY_FAVORITES_KEY}.`));
			if (marked) void import('#lib/library/cache.js').then((cache) => cache.resumeFavoritesPurges(), () => {});
		} catch {
			// Storage is unavailable: nothing was marked.
		}
	});

	$effect(() => {
		const offToasts = onToasts((list) => {
			toasts = [...list];
		});
		const offPanel = onRightPanel((panel) => {
			rightSnippet = panel;
		});
		const offAuth = subscribeLocalAuthTransition(clearShellAtAuthBoundary);
		const onStorage = (event: StorageEvent): void => {
			if (event.key === LIBRARY_AUTH_TRANSITION_KEY) clearShellAtAuthBoundary();
		};
		window.addEventListener('storage', onStorage);
		return () => {
			offToasts();
			offPanel();
			offAuth();
			window.removeEventListener('storage', onStorage);
		};
	});

	// Each route supplies its own main landmark.
	function focusMain(event?: MouseEvent): void {
		const main = document.querySelector('main');
		if (!main) return;
		event?.preventDefault();
		if (!main.hasAttribute('tabindex')) main.setAttribute('tabindex', '-1');
		main.focus();
	}
</script>

<svelte:head>
	<link rel="icon" href={favicon} />
	<link rel="manifest" href="/manifest.webmanifest" />
	<meta name="theme-color" content="#0b0d12" />
</svelte:head>

{#if page.route.id !== '/'}
	<a class="skip-link" href="#main-content" onclick={focusMain}>Skip to content</a>
{/if}

{#if isPublicRoute && page.route.id !== '/'}
	<header class="nt-public-topbar" data-testid="shell-topbar">
		<div class="nt-public-container nt-public-topbar-inner">
			<Brand href="/" />
			<nav class="nt-public-nav" aria-label="Public">
				<a href="/pricing" aria-current={page.route.id === '/pricing' ? 'page' : undefined}>Pricing</a>
				<a href="/login" aria-current={page.route.id === '/login' ? 'page' : undefined}>Log in</a>
			</nav>
			<div class="nt-appearance nt-public-appearance">
				<label for="nt-appearance-select">Appearance</label>
				<select id="nt-appearance-select" value={appearance} onchange={onAppearanceChange}>
					<option value="system">System</option>
					<option value="light">Light</option>
					<option value="dark">Dark</option>
				</select>
			</div>
		</div>
	</header>
	{@render children()}
{:else if isPublicRoute}
	{@render children()}
{:else if data?.shellMember}
	<data.shellMember {children} {data} {appearance} {systemDark} {chooseAppearance} {AppPlayer} {rightSnippet}
		{claimShareEntry} {openNowPlaying} />
{:else}
	{@render children()}
{/if}

{#if toasts.length > 0}
	{#await import('#lib/shell/ToastHost.svelte') then { default: ToastHost }}
		<ToastHost {toasts} />
	{:catch}
		<!-- An offline chunk miss drops the toast instead of throwing an unhandled rejection. -->
	{/await}
{/if}

{#if paywall && PaywallModal}
	<PaywallModal model={paywall} onclose={dismissPaywall} />
{/if}

<style>
	.skip-link {
		position: absolute;
		inset-inline-start: var(--nt-space-3);
		top: var(--nt-space-2);
		z-index: 10;
		padding: var(--nt-space-2) var(--nt-space-3);
		border-radius: var(--nt-radius);
		background: var(--nt-bg-raised);
		color: var(--nt-fg);
		transform: translateY(-300%);
	}

	.skip-link:focus-visible {
		transform: none;
	}
</style>
