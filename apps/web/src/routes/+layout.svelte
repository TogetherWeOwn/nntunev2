<script lang="ts">
	import { tick, untrack } from 'svelte';
	import type { Snippet } from 'svelte';
	import { afterNavigate, goto, snapshot } from '$app/navigation';
	import { page } from '$app/state';
	import { PUBLIC_API_BASE_URL } from '$app/env/public';
	import favicon from '#lib/assets/favicon.svg';
	import { onPaywall } from '#lib/billing/paywall-bus.js';
	import type { PaywallModel } from '#lib/billing/planLimit.js';
	import { clearSignedInEmail } from '#lib/signed-in-email.js';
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
	import { setShellAppearance } from '#lib/shell/appearance.js';
	import Icon from '#lib/design/Icon.svelte';
	import { isPublicPath, matchesBoundary } from '#lib/shell/public-routes.js';
	import '../app.css';
	import '#lib/shell/public.css';
	import type { LayoutProps } from './$types';

	let { children, data }: LayoutProps = $props();

	const focusedPlayer = $derived(page.route.id === '/now-playing');
	setShellAppearance(() => appearanceControl);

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

	type Appearance = 'system' | 'light' | 'dark';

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

	const APPEARANCE_CHOICES = [['system', 'System'], ['light', 'Light'], ['dark', 'Dark']] as const;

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

	// Browsers without the Navigation API cannot tell, so both stay enabled there.
	let canGoBack = $state(false);
	let canGoForward = $state(false);
	$effect(() => {
		const entries = 'navigation' in window ? (window.navigation as Navigation) : undefined;
		const read = () => {
			canGoBack = entries?.canGoBack ?? true;
			canGoForward = entries?.canGoForward ?? true;
		};
		read();
		entries?.addEventListener('currententrychange', read);
		return () => entries?.removeEventListener('currententrychange', read);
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

	type PrimaryDestination = 'home' | 'search' | 'library';

	// Longest base first so nested destinations win: exactly the
	// most-specific boundary match carries aria-current. Entity routes,
	// boundary look-alikes (/library2, /accountant) and everything outside
	// the three destinations mark nothing.
	const primaryDestination = $derived.by((): PrimaryDestination | null => {
		const pathname = page.url.pathname;
		if (matchesBoundary(pathname, '/home')) return 'home';
		if (matchesBoundary(pathname, '/search')) return 'search';
		if (matchesBoundary(pathname, '/library')) return 'library';
		return null;
	});

	// Account and settings are not primary destinations: their marker lives
	// on the opened account menu's entry, never on the primary navigation.
	const accountEntryCurrent = $derived.by((): boolean =>
		matchesBoundary(page.url.pathname, '/account')
	);
	const settingsEntryCurrent = $derived.by((): boolean =>
		matchesBoundary(page.url.pathname, '/settings')
	);

	// Closed menus contribute no tab stops or accessible controls.
	let openMenu = $state<'account' | null>(null);
	let menuOpener = $state<HTMLElement | null>(null);

	const MENU_ITEMS = '[role^="menuitem"]:not([disabled])';

	function focusFirstMenuItem(menuId: string): void {
		document.getElementById(menuId)?.querySelector<HTMLElement>(MENU_ITEMS)?.focus();
	}

	async function toggleMenu(kind: 'account', event: MouseEvent): Promise<void> {
		const trigger = event.currentTarget as HTMLElement;
		if (openMenu === kind) {
			openMenu = null;
			menuOpener = null;
		} else {
			openMenu = kind;
			menuOpener = trigger;
			// Move focus from the trigger into the menu so keyboard users
			// land on the first item instead of tabbing from the button.
			await tick();
			focusFirstMenuItem('nt-account-menu');
		}
	}

	function closeMenus(refocusOpener = false): void {
		openMenu = null;
		if (refocusOpener && menuOpener?.isConnected) menuOpener.focus();
		menuOpener = null;
	}

	function onMenuKeydown(event: KeyboardEvent): void {
		if (event.key === 'Escape') {
			closeMenus(true);
			return;
		}
		if (event.key !== 'ArrowDown' && event.key !== 'ArrowUp') return;
		// Arrow keys travel between items within the open menu; the menu
		// keeps the roles, so traversal must not depend on Tab order.
		const root = (event.currentTarget as HTMLElement).closest('[data-menu-root]');
		const items = root ? [...root.querySelectorAll<HTMLElement>(MENU_ITEMS)] : [];
		if (items.length === 0) return;
		event.preventDefault();
		const active = document.activeElement as HTMLElement | null;
		const at = active ? items.indexOf(active) : -1;
		const next =
			event.key === 'ArrowDown'
				? items[(at + 1) % items.length]
				: items[(at - 1 + items.length) % items.length];
		next?.focus();
	}

	function onMenuFocusOut(event: FocusEvent): void {
		const root = event.currentTarget as HTMLElement;
		const next = event.relatedTarget as Node | null;
		// Focus left the menu root entirely (Tab out, pointer elsewhere):
		// drop the menu rather than leaving a detached panel behind.
		if (!next || !root.contains(next)) {
			openMenu = null;
			menuOpener = null;
		}
	}

	function onDocumentClick(event: MouseEvent): void {
		if (!openMenu) return;
		// Button toggles own their clicks; menu-item clicks navigate (which
		// closes via afterNavigate). Anything else dismisses the menu.
		if ((event.target as HTMLElement).closest('[data-menu-root]')) return;
		openMenu = null;
		menuOpener = null;
	}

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

	// Any navigation drops an open menu. Restore focus after Kit's own focus reset.
	afterNavigate((navigation) => {
		openMenu = null;
		menuOpener = null;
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

	// Top-bar search: plain navigation to the Search page, never
	// search-as-you-type. No request fires until the Search page itself
	// loads its results from the library API.
	let searchText = $state('');

	function onSearchSubmit(event: SubmitEvent): void {
		event.preventDefault();
		const query = searchText.trim();
		searchText = '';
		goto(query ? `/search?q=${encodeURIComponent(query)}` : '/search');
	}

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

	// Sign-out from the account menu. Same boundary crossing as the security
	// page (drop this tab's library snapshots and identity label, broadcast
	// the transition, then leave for /login); the API client stays out of
	// the layout chunk via a dynamic import. A refused sign-out keeps the
	// session and reports through a toast, never through chrome text.
	let signingOut = $state(false);

	async function signOut(): Promise<void> {
		if (signingOut) return;
		signingOut = true;
		closeMenus();
		let cache!: typeof import('#lib/library/cache.js');
		try {
			// Load the purge before the request: a failed import must not follow a successful sign-out.
			const [{ ApiClient, ApiError }, loaded] = await Promise.all([
				import('#lib/api/client.js'),
				import('#lib/library/cache.js')
			]);
			cache = loaded;
			const client = new ApiClient({ baseUrl: PUBLIC_API_BASE_URL });
			try {
				await client.logout();
			} catch (error) {
				if (error instanceof ApiError && error.status !== 401) showRequestReference(error.requestId);
				if (!(error instanceof ApiError) || error.status !== 401) throw error;
				// A 401 means the session is already gone: cross the boundary
				// exactly like a successful sign-out.
			}
		} catch {
			pushToast('Could not sign out. Please try again.');
			signingOut = false;
			return;
		}
		clearToasts();
		const purge = cache.invalidateLibraryCache();
		clearSignedInEmail();
		notifyLocalAuthTransition();
		await purge;
		signingOut = false;
		window.location.href = '/login';
	}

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

<svelte:document onclick={onDocumentClick} />

{#if page.route.id !== '/'}
	<a class="skip-link" href="#main-content" onclick={focusMain}>Skip to content</a>
{/if}

{#if isPublicRoute && page.route.id !== '/'}
	<header class="nt-public-topbar" data-testid="shell-topbar">
		<div class="nt-public-container nt-public-topbar-inner">
			{@render brand('/')}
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
{:else}
	{#if !focusedPlayer}
	<header class="nt-topbar" data-testid="shell-topbar">
		<div class="nt-topbar-start">
			{@render brand('/home')}
			<button type="button" class="nt-round nt-history" aria-label="Go back" title="Go back"
				disabled={!canGoBack} onclick={() => history.back()}>
				<Icon name="chevron-left" size={20} />
			</button>
			<button type="button" class="nt-round nt-history" aria-label="Go forward" title="Go forward"
				disabled={!canGoForward} onclick={() => history.forward()}>
				<Icon name="chevron-right" size={20} />
			</button>
		</div>
		<div class="nt-topbar-center">
			<nav aria-label="Primary" class="nt-topbar-nav">
				<a class="nt-round nt-home" href="/home" aria-label="Home" aria-current={primaryDestination === 'home' ? 'page' : undefined}>
					<Icon name={primaryDestination === 'home' ? 'house-filled' : 'house'} size={24} />
				</a>
			</nav>
			<form class="nt-topbar-search" role="search" aria-label="Top bar" onsubmit={onSearchSubmit}>
				<Icon name="search" size={20} />
				<input
					type="search"
					name="q"
					aria-label="Search"
					placeholder="Search artists, albums and tracks"
					autocomplete="off"
					bind:value={searchText}
				/>
				<a class="nt-browse" href="/search" aria-label="Browse" title="Browse" aria-current={primaryDestination === 'search' ? 'page' : undefined}>
					<Icon name="folder" size={20} />
				</a>
			</form>
		</div>
		<div class="nt-menu-root" data-menu-root onfocusout={onMenuFocusOut}>
			<button
				type="button"
				class="nt-round"
				aria-label="Account menu"
				aria-haspopup="menu"
				aria-expanded={openMenu === 'account'}
				aria-controls="nt-account-menu"
				onclick={(event) => toggleMenu('account', event)}
				onkeydown={onMenuKeydown}
			>
				<Icon name="user" size={18} />
			</button>
			{#if openMenu === 'account'}
				<div class="nt-menu" role="menu" tabindex="-1" id="nt-account-menu" onkeydown={onMenuKeydown}>
					<a
						role="menuitem"
						href="/account/billing"
						aria-current={accountEntryCurrent ? 'page' : undefined}
					>
						Account
					</a>
					<a
						role="menuitem"
						href="/settings"
						aria-current={settingsEntryCurrent ? 'page' : undefined}
					>
						Settings
					</a>
					<div class="nt-menu-group" role="group" aria-label="Appearance">
						<span aria-hidden="true">Appearance</span>
						{#each APPEARANCE_CHOICES as [value, label] (value)}
							<button type="button" role="menuitemradio" aria-checked={appearance === value}
								onclick={() => chooseAppearance(value)}>
								{label}{#if appearance === value}<Icon name="check" size={16} />{/if}
							</button>
						{/each}
					</div>
					<button type="button" role="menuitem" onclick={signOut} disabled={signingOut}>
						Sign out
					</button>
				</div>
			{/if}
		</div>
	</header>
	{/if}
	{#snippet appBody(nowPlaying: Snippet | null = null)}
	{@const panel = nowPlaying ?? rightSnippet}
	<div class="nt-body" class:nt-body-focused={focusedPlayer}>
		{#if !focusedPlayer}
		<div class="nt-rail" data-testid="shell-rail">
			<a class="nt-rail-library" href="/library" aria-label="Your Library" title="Your Library"
				aria-current={primaryDestination === 'library' ? 'page' : undefined}>
				<Icon name="library" size={22} />
			</a>
			{#if data?.shellSidebar}<data.shellSidebar />{/if}
		</div>
		{/if}
		{@render children()}
		{#if panel}
			<aside class="nt-right-panel nt-wrap" data-testid="right-panel">
				{@render panel()}
			</aside>
		{/if}
	</div>
	{/snippet}
	{#if page.route.id === null || !AppPlayer}
		{@render appBody()}
	{:else}
		<AppPlayer {claimShareEntry} {openNowPlaying} children={appBody} mode={page.route.id === '/now-playing' ? 'expanded' : 'sticky'}
			signedOut={page.route.id === '/account/billing' && page.data.signedOut === true} />
	{/if}
	{#if !focusedPlayer}<nav aria-label="Primary" data-testid="shell-tabbar" class="nt-tabbar">
		<a href="/home" aria-current={primaryDestination === 'home' ? 'page' : undefined}>
			<Icon name="house" size={18} /><span>Home</span>
		</a>
		<a href="/search" aria-current={primaryDestination === 'search' ? 'page' : undefined}>
			<Icon name="search" size={18} /><span>Search</span>
		</a>
		<a href="/library" aria-current={primaryDestination === 'library' ? 'page' : undefined}>
			<Icon name="library" size={18} /><span>Your Library</span>
		</a>
	</nav>{/if}
{/if}

{#snippet appearanceControl()}
	<div class="nt-appearance nt-appearance-control">
		<Icon name={appearance === 'dark' || (appearance === 'system' && systemDark) ? 'moon' : 'sun'} size={18} />
		<label for="nt-appearance-select">Appearance</label>
		<span class="nt-appearance-chevron"><Icon name="chevron-down" size={14} /></span>
		<select id="nt-appearance-select" value={appearance} onchange={onAppearanceChange}>
			<option value="system">System</option>
			<option value="light">Light</option>
			<option value="dark">Dark</option>
		</select>
	</div>
{/snippet}

{#snippet brand(href: string)}
	<a class="nt-brand" {href}><span class="nt-mark"><Icon name="mark" size={20} /></span><span class="nt-brand-name">NNTune</span></a>
{/snippet}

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

	.nt-brand {
		display: inline-flex;
		align-items: center;
		gap: .65rem;
		color: var(--nt-fg);
		font-size: 1.34rem;
		font-weight: 800;
		letter-spacing: -.055em;
		text-decoration: none;
		white-space: nowrap;
		justify-self: start;
	}

	.nt-mark {
		display: grid;
		place-items: center;
		inline-size: 2.06rem;
		aspect-ratio: 1;
		border-radius: .62rem;
		background: var(--nt-accent);
		color: var(--nt-accent-fg);
	}

	.nt-topbar {
		display: grid;
		grid-template-columns: minmax(max-content, 1fr) minmax(0, 33.5rem) minmax(max-content, 1fr);
		align-items: center;
		gap: var(--nt-space-3);
		block-size: var(--nt-topbar-h);
		padding: var(--nt-space-2) var(--nt-space-3);
	}

	.nt-topbar-start, .nt-topbar-center { display: flex; align-items: center; gap: var(--nt-space-2); min-inline-size: 0; }
	.nt-brand { margin-inline-end: var(--nt-space-2); }
	.nt-topbar .nt-brand-name { position: absolute; clip-path: inset(50%); }

	.nt-round, .nt-topbar-search, .nt-appearance-control {
		min-block-size: var(--nt-control);
		border: 0;
		background: var(--nt-shell-elevated);
		color: var(--nt-fg);
	}

	.nt-round {
		display: grid;
		flex: none;
		place-items: center;
		inline-size: var(--nt-control);
		padding: 0;
		border-radius: 50%;
		text-decoration: none;
		cursor: pointer;
	}

	.nt-history { min-block-size: var(--nt-control-sm); block-size: var(--nt-control-sm); inline-size: var(--nt-control-sm); }
	.nt-history:disabled { opacity: .4; cursor: default; }

	.nt-round:not(:disabled):hover, .nt-topbar-search:hover, .nt-appearance-control:hover {
		background: var(--nt-shell-hover);
	}

	.nt-topbar-search, .nt-appearance-control {
		display: flex;
		align-items: center;
		gap: .65rem;
	}

	.nt-topbar-search {
		flex: 1 1 0;
		min-inline-size: 0;
		max-inline-size: 30rem;
		padding-inline: 1rem .5rem;
		border-radius: var(--nt-radius-pill);
		color: var(--nt-fg-muted);
	}

	.nt-topbar-search:focus-within, .nt-appearance-control:focus-within {
		outline: var(--nt-focus-ring-width) solid var(--nt-focus-ring);
		outline-offset: var(--nt-focus-ring-offset);
	}

	.nt-topbar-search input {
		min-inline-size: 0;
		width: 100%;
		padding: .4rem 0;
		border: 0;
		outline: none;
		background: transparent;
		color: var(--nt-fg);
		font: inherit;
		font-size: var(--nt-text-sm);
	}

	.nt-browse {
		display: grid;
		flex: none;
		place-items: center;
		inline-size: var(--nt-control-sm);
		block-size: var(--nt-control-sm);
		border-inline-start: 1px solid var(--nt-border);
		padding-inline-start: var(--nt-space-2);
		box-sizing: content-box;
		color: var(--nt-fg-muted);
	}
	.nt-browse:hover, .nt-browse[aria-current='page'] { color: var(--nt-fg); }

	.nt-appearance-control {
		position: relative;
		inline-size: fit-content;
		padding: 0 1rem;
		border-radius: var(--nt-radius-pill);
		font-size: .81rem;
		font-weight: 700;
	}

	.nt-appearance-control select {
		position: absolute;
		inset: 0;
		width: 100%;
		margin: 0;
		opacity: 0;
		cursor: pointer;
	}

	.nt-body {
		container: shell / inline-size;
		display: grid;
		grid-template-columns: var(--nt-rail-w) minmax(0, 1fr) auto;
		gap: var(--nt-shell-gap);
		padding: 0 var(--nt-shell-gap) var(--nt-shell-gap);
		block-size: calc(100dvh - var(--nt-topbar-h) - var(--nt-active-player-h, 0px));
	}

	.nt-rail, .nt-body > :global(main), .nt-right-panel {
		min-block-size: 0;
		overflow-y: auto;
		overscroll-behavior: contain;
		border-radius: var(--nt-radius-pane);
		background: var(--nt-shell-pane);
	}

	.nt-body > :global(main) { min-inline-size: 0; max-inline-size: none; margin-inline: 0; }
	.nt-body-focused { display: block; block-size: auto; min-block-size: 100dvh; padding: 0; }

	.nt-rail {
		display: flex;
		flex-direction: column;
		gap: .85rem;
		padding: 1rem .8rem;
		overflow: visible;
	}

	.nt-rail-library { display: none; }
	.nt-rail-library:hover { background: var(--nt-shell-hover); color: var(--nt-fg); }
	.nt-rail-library[aria-current='page'] { background: var(--nt-shell-elevated); color: var(--nt-fg); }

	.nt-tabbar a {
		display: flex;
		align-items: center;
		color: var(--nt-fg-muted);
		font-weight: 700;
		text-decoration: none;
	}

	.nt-tabbar a[aria-current='page'] { color: var(--nt-accent); }

	.nt-menu-root {
		position: relative;
		justify-self: end;
	}

	.nt-menu {
		position: absolute;
		top: calc(100% + var(--nt-space-1));
		inset-inline-end: 0;
		z-index: var(--nt-z-popover);
		box-shadow: var(--nt-shadow-overlay);
		display: flex;
		flex-direction: column;
		min-width: 12rem;
		padding: var(--nt-space-1);
		border: 1px solid var(--nt-border);
		border-radius: var(--nt-radius);
		background: var(--nt-bg-raised);
		color: var(--nt-fg);
	}

	.nt-menu [role^='menuitem'] {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: var(--nt-space-3);
		cursor: pointer;
		padding: var(--nt-space-2);
		border: 0;
		border-radius: var(--nt-radius);
		background: transparent;
		color: var(--nt-fg);
		text-align: start;
		text-decoration: none;
		font: inherit;
	}

	.nt-menu [role^='menuitem']:not(:disabled):hover { background: var(--nt-shell-hover); }

	.nt-menu-group {
		display: flex;
		flex-direction: column;
		margin-block: var(--nt-space-1);
		padding-block: var(--nt-space-1);
		border-block: 1px solid var(--nt-border);
	}
	.nt-menu-group > span { padding-inline: var(--nt-space-2); color: var(--nt-fg-muted); font-size: var(--nt-text-xs); }

	.nt-menu [role='menuitem'][aria-current='page'] {
		font-weight: 600;
		text-decoration: underline;
	}

	.nt-tabbar { display: none; background: var(--nt-shell-pane); }

	.nt-body:has(> .nt-right-panel) > :global(main) { width: 100%; }

	.nt-right-panel {
		width: clamp(var(--nt-panel-w-min), 22vw, var(--nt-panel-w-max));
		min-width: 0;
		margin: 0;
		padding-block: var(--nt-space-3);
	}

	@media (width <= 63.9375rem) {
		.nt-body { --nt-rail-w: var(--nt-rail-w-icons); }
		.nt-rail { padding-inline: .42rem; }
		.nt-rail-library {
			display: grid;
			flex: none;
			place-items: center;
			min-block-size: var(--nt-control);
			border-radius: var(--nt-radius-pane);
			color: var(--nt-fg-muted);
		}
	}

	@media (max-width: 799px) {
		.nt-rail { display: none; }
		.nt-body { display: block; block-size: auto; min-block-size: calc(100dvh - var(--nt-topbar-h) - var(--nt-tabbar-h) - var(--nt-active-player-h, 0px)); padding: 0; }
		.nt-body > :global(main) { overflow: visible; border-radius: 0; background: none; }
		.nt-topbar { grid-template-columns: auto minmax(0, 1fr) auto; gap: .45rem; padding-inline: .65rem; }
		.nt-history, .nt-topbar-nav, .nt-browse { display: none; }
		.nt-topbar-search, .nt-menu-root > button { min-block-size: 2.45rem; }
		.nt-menu-root > button { inline-size: 2.45rem; }
		.nt-topbar-search { max-inline-size: none; padding-inline-end: 1rem; }
		.nt-brand { font-size: 1.05rem; gap: .35rem; margin: 0; }
		.nt-topbar .nt-brand { gap: 0; }
		.nt-mark { inline-size: 1.65rem; border-radius: .5rem; }
		:global(.focus-actions) .nt-appearance-control { min-block-size: 2.45rem; padding-inline: .65rem; }
		:global(.focus-actions) .nt-appearance-control label { position: absolute; clip-path: inset(50%); }
		:global(.focus-actions) .nt-appearance-chevron { display: none; }

		.nt-tabbar {
			position: fixed;
			inset: auto 0 0;
			z-index: var(--nt-z-rail);
			display: flex;
			border-top: 1px solid var(--nt-border);
			min-block-size: var(--nt-tabbar-h);
			padding-block-end: env(safe-area-inset-bottom);
		}

		.nt-tabbar a {
			flex: 1 1 0;
			flex-direction: column;
			justify-content: center;
			gap: .2rem;
			min-block-size: 3.25rem;
			padding: .15rem;
			border-radius: 0;
			font-size: .75rem;
			text-align: center;
		}

		.nt-tabbar a:focus-visible { outline-offset: -3px; }
	}
</style>
