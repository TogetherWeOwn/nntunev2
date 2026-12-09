<script lang="ts">
	import { tick } from 'svelte';
	import type { Snippet } from 'svelte';
	import { afterNavigate } from '$app/navigation';
	import { page } from '$app/state';
	import { PUBLIC_API_BASE_URL } from '$app/env/public';
	import { clearSignedInEmail } from '#lib/signed-in-email.js';
	import { notifyLocalAuthTransition } from '#lib/auth-transition.js';
	import { clearToasts, pushToast, showRequestReference } from '#lib/shell/toasts.js';
	import { setShellAppearance, type Appearance } from '#lib/shell/appearance.js';
	import Icon from '#lib/design/Icon.svelte';
	import { matchesBoundary } from '#lib/shell/public-routes.js';
	import Brand from './Brand.svelte';

	// The signed-in chrome: top bar, rail, account menu, tab bar and the player host. The root
	// layout loads it only off the public routes, so signed-out pages never download it.
	let { children, data, appearance, systemDark, chooseAppearance, AppPlayer, rightSnippet, claimShareEntry, openNowPlaying }: {
		children: Snippet;
		data: {
			shellSidebar: typeof import('#lib/shell/LibrarySidebar.svelte').default | null;
			shellSearch: typeof import('#lib/search/TopBarSearch.svelte').default | null;
		};
		appearance: Appearance;
		systemDark: boolean;
		chooseAppearance: (value: Appearance) => void;
		AppPlayer: typeof import('#lib/player/AppPlayer.svelte').default | null;
		rightSnippet: Snippet | null;
		claimShareEntry: (libraryShareOwner: string, restoredQueue: boolean) => boolean;
		openNowPlaying: (event: MouseEvent) => void;
	} = $props();

	const focusedPlayer = $derived(page.route.id === '/now-playing');
	setShellAppearance(() => appearanceControl);

	let member = $state.raw<typeof import('#lib/shell/member-shell.js') | null>(null);
	$effect(() => {
		void import('#lib/shell/member-shell.js').then((loaded) => (member = loaded));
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

	// Any navigation drops an open menu.
	afterNavigate(() => {
		openMenu = null;
		menuOpener = null;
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
</script>

<svelte:document onclick={onDocumentClick} />

{#if !focusedPlayer}
<header class="nt-topbar" data-testid="shell-topbar">
	<div class="nt-topbar-start">
		<Brand href="/home" />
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
		{#if data?.shellSearch}<data.shellSearch browseCurrent={primaryDestination === 'search'} />{/if}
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
				{#if member}
					<member.AccountMenuItems appearance={appearance} choose={chooseAppearance} {signOut} {signingOut}
						accountCurrent={accountEntryCurrent} settingsCurrent={settingsEntryCurrent} close={closeMenus} />
				{/if}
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

{#snippet appearanceControl()}
	<div class="nt-appearance nt-appearance-control">
		<Icon name={appearance === 'dark' || (appearance === 'system' && systemDark) ? 'moon' : 'sun'} size={18} />
		<label for="nt-appearance-select">Appearance</label>
		<span class="nt-appearance-chevron"><Icon name="chevron-down" size={14} /></span>
		<select id="nt-appearance-select" value={appearance} onchange={(event) => chooseAppearance(event.currentTarget.value as Appearance)}>
			<option value="system">System</option>
			<option value="light">Light</option>
			<option value="dark">Dark</option>
		</select>
	</div>
{/snippet}

<style>
	.nt-topbar {
		display: grid;
		grid-template-columns: minmax(max-content, 1fr) minmax(0, 33.5rem) minmax(max-content, 1fr);
		align-items: center;
		gap: var(--nt-space-3);
		block-size: var(--nt-topbar-h);
		padding: var(--nt-space-2) var(--nt-space-3);
	}

	.nt-topbar-start, .nt-topbar-center { display: flex; align-items: center; gap: var(--nt-space-2); min-inline-size: 0; }
	.nt-topbar :global(.nt-brand-name) { position: absolute; clip-path: inset(50%); }

	.nt-round, :global(.nt-topbar-search), .nt-appearance-control {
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

	.nt-round:not(:disabled):hover, :global(.nt-topbar-search):hover, .nt-appearance-control:hover {
		background: var(--nt-shell-hover);
	}

	:global(.nt-topbar-search), .nt-appearance-control {
		display: flex;
		align-items: center;
		gap: .65rem;
	}

	:global(.nt-topbar-search) {
		position: relative;
		flex: 1 1 0;
		min-inline-size: 0;
		max-inline-size: 30rem;
		padding-inline: 1rem .5rem;
		border-radius: var(--nt-radius-pill);
		color: var(--nt-fg-muted);
	}

	:global(.nt-topbar-search):focus-within, .nt-appearance-control:focus-within {
		outline: var(--nt-focus-ring-width) solid var(--nt-focus-ring);
		outline-offset: var(--nt-focus-ring-offset);
	}

	:global(.nt-topbar-search input) {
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

	:global(.nt-browse) {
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
	:global(.nt-browse:hover), :global(.nt-browse[aria-current='page']) { color: var(--nt-fg); }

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
		.nt-history, .nt-topbar-nav, :global(.nt-browse) { display: none; }
		:global(.nt-topbar-search), .nt-menu-root > button { min-block-size: 2.45rem; }
		.nt-menu-root > button { inline-size: 2.45rem; }
		:global(.nt-topbar-search) { max-inline-size: none; padding-inline-end: 1rem; }
		.nt-topbar :global(.nt-brand) { gap: 0; }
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
