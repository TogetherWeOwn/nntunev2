<script module lang="ts">
	import { mount, onMount, tick, unmount, untrack, type Snippet } from 'svelte';
	import { subscribeLocalAuthTransition } from '../auth-transition.js';
	import { subscribeAuthFenceInvalidation } from '../auth-fence.js';
	import { browserStorage, LIBRARY_AUTH_TRANSITION_KEY } from '../library/cache.js';
	import { LIBRARY_ACCESS_REFUSED_EVENT } from '../library/refresh.js';
	import { displayArtist, displayTitle } from '../library/order.js';
	import { clearMiniPlayerHint } from '../shell/mini-player.js';
	import { monoOutput } from './monoOutput.js';
	import { memberSettings } from '../settings/member-settings.svelte.js';
	import { shellQueue } from '../shell/queue-panel.svelte.js';
	import { readRightPanel, setRightPanel } from '../shell/right-panel.js';
	import NativeAudio from './NativeAudio.svelte';
	import MiniPlayer from './MiniPlayer.svelte';
	import NativePlayer from './NativePlayer.svelte';
	import type ShortcutHelp from './ShortcutHelp.svelte';
	import { createCurrentTrackFavorite } from './currentTrackFavorite.svelte.js';
	import { appShortcutActions, handleAppShortcut, playbackShortcutActions, type ShortcutHelpHost } from './appShortcuts.js';
	import { setAppPlayer, type PlayerTools } from './appPlayerContext.js';
	import { createMiniPlayerHost, miniPlayerSupported } from './pictureInPicture.js';
	import { createPlayerController } from './controller.svelte.js';
	import { createDeviceConnect } from './connect.svelte.js';
	import { createQueue } from './queue.js';
	import { hidden, isQueueTrackBlocked } from '../settings/hidden.svelte.js';
	import { autoplaySeeds } from './autoplay.js';
</script>
<script lang="ts">
	import { goto } from '$app/navigation';
	import { PUBLIC_BROWSER_PLAYBACK } from '$app/env/public';
	let { children, signedOut, mode = 'inline', rememberPlayerOpener }: {
		children: Snippet<[nowPlaying: Snippet | null]>;
		signedOut?: boolean;
		mode?: 'inline' | 'sticky' | 'expanded';
		rememberPlayerOpener?: (id: string) => void;
	} = $props();
	function openNowPlaying(event: MouseEvent): void {
		if (!rememberPlayerOpener || event.defaultPrevented || event.button !== 0 || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return;
		event.preventDefault();
		const link = event.currentTarget as HTMLElement;
		rememberPlayerOpener(link.id);
		const lyrics = link.dataset.lyrics === undefined ? {} : { showLyrics: true as const };
		void goto('/now-playing', { state: { nowPlayingFromMini: true, ...lyrics } });
	}
	const sticky = $derived(mode === 'sticky');
	const expanded = $derived(mode === 'expanded');

	// The history entry keeps its claim for this sign-in across Back, Forward and player remounts.
	function claimShareEntry(owner: string) {
		if (history.state?.libraryShareOwner === owner) return false;
		// The router's own replaceState would cancel a navigation that is still loading.
		history.replaceState({ ...history.state, libraryShareOwner: owner }, '');
		return true;
	}

	const controller = createPlayerController(createQueue([]), { flush: tick }, undefined, PUBLIC_BROWSER_PLAYBACK ? {} : undefined, isQueueTrackBlocked);
	let miniPlayerOpen = $state(false);
	const tools: PlayerTools = {
		get miniPlayerOpen() { return miniPlayerOpen; },
		get miniPlayerSupported() { return miniPlayerSupported(); },
		toggleMiniPlayer() { if (miniPlayerOpen) miniPlayer.close(); else void miniPlayer.open(); },
		openShortcuts: (from) => void openShortcutHelp(from)
	};
	const player = setAppPlayer(Object.assign(controller, { currentFavorite: createCurrentTrackFavorite(controller.queue), tools, connect: createDeviceConnect(controller),
		claimShareEntry }));
	const { queue, media } = player;
	const { speed, speed: { state: speedState }, repeat } = media;
	const attachNativeAudio = media.attach;
	const sound = media.sound.state;
	const { track: currentTrack, streamUrl, canPlay, protectedPlay } = $derived(player.selection);
	const sleepTimer = media.sleepTimer;
	let controls = $state.raw<typeof import('./appPlayerControls.js')>();
	let controlsUnavailable = $state(false);
	$effect(() => {
		if (!canPlay || controls) return;
		let active = true;
		void import('./appPlayerControls.js').then(
			(view) => { if (active) controls = view; },
			() => { if (active) controlsUnavailable = true; }
		);
		return () => { active = false; };
	});
	let ShortcutHelpView = $state.raw<typeof import('./ShortcutHelp.svelte').default>();
	$effect(() => {
		if (signedOut || controller.device) return;
		const timer = setTimeout(() => void import('./registerIdleDevice.js').then(({ registerIdleDevice }) => registerIdleDevice(controller)), 2_500);
		return () => clearTimeout(timer);
	});
	let shortcutHelp = $state.raw<ReturnType<typeof ShortcutHelp>>();
	async function openShortcutHelp(from?: HTMLElement) {
		const opener = from ?? (document.activeElement instanceof HTMLElement ? document.activeElement : undefined);
		ShortcutHelpView ??= (await import('./ShortcutHelp.svelte')).default;
		await tick();
		await shortcutHelp?.open(opener);
	}
	const help: ShortcutHelpHost = { isOpen: () => shortcutHelp?.isOpen() ?? false, open: (from) => void openShortcutHelp(from) };
	const mini: ShortcutHelpHost = { isOpen: () => false, open() {} };
	const miniPlayer = createMiniPlayerHost((root, win) => {
		const view = mount(MiniPlayer, { target: root, props: { player, onback: () => { miniPlayer.close(); window.focus(); } } });
		const onKeydown = (event: KeyboardEvent) => handleAppShortcut(event, player, mini, win.document, playbackShortcutActions);
		win.addEventListener('keydown', onKeydown);
		return () => { win.removeEventListener('keydown', onKeydown); void unmount(view); };
	}, (open) => { miniPlayerOpen = open; });
	$effect.pre(() => { if (signedOut) untrack(player.purgeAtAuthBoundary); });
	$effect(() => { if (!signedOut) void hidden.load(); });
	$effect(() => monoOutput.set(memberSettings.value.mono_audio));
	// An account switch clears the settings read at mount. Read the new listener's once they queue songs.
	$effect(() => { if (!signedOut && !memberSettings.loaded && $queue.tracks.length) void untrack(memberSettings.load); });
	let autoplayed: string | undefined;
	$effect(() => {
		const seeds = !signedOut && memberSettings.loaded && memberSettings.value.autoplay
			? autoplaySeeds($queue, player.transportStatus, $repeat, isQueueTrackBlocked) : null;
		if (!seeds) return void (autoplayed = undefined);
		if (seeds.key === autoplayed) return;
		autoplayed = seeds.key;
		const asker = untrack(() => player.sessionOwner);
		void import('../catalogue/radio.js').then(({ continueWithRadio }) => continueWithRadio(player, seeds.mbids, seeds.key, asker));
	});
	$effect.pre(() => {
		const offAuth = subscribeLocalAuthTransition(player.purgeAtAuthBoundary);
		const listeners = new AbortController();
		const options = { signal: listeners.signal };
		subscribeAuthFenceInvalidation(queue.clearSavedLibraryQueue, listeners.signal);
		window.addEventListener('storage', ({ key }) => key === LIBRARY_AUTH_TRANSITION_KEY && player.purgeAtAuthBoundary(), options);
		window.addEventListener(LIBRARY_ACCESS_REFUSED_EVENT, player.purgeAtAuthBoundary, options);
		return () => { offAuth(); listeners.abort(); };
	});
	let QueuePanel = $state.raw<typeof import('./QueuePanel.svelte').default>();
	const showQueue = $derived(shellQueue.open && shellQueue.wide && !shellQueue.hosted && !signedOut);
	$effect(() => {
		if (showQueue && !QueuePanel) void import('./QueuePanel.svelte').then((view) => (QueuePanel = view.default));
	});
	$effect.pre(() => {
		if (!showQueue) return;
		setRightPanel(queueSlot);
		return () => { if (readRightPanel() === queueSlot) setRightPanel(null); };
	});
	// Queue and Connect notices ("Could not reach …") reach a screen reader with the queue closed too. The open queue speaks
	// them itself, so whatever it already said is not said again here when it closes.
	const queueClosed = $derived(!showQueue && !shellQueue.hosted);
	let spoken = $state.raw(player.queueAnnouncement);
	$effect.pre(() => { if (!queueClosed) spoken = player.queueAnnouncement; });
	let ListeningBar = $state.raw<typeof import('./ListeningBar.svelte').default>();
	$effect(() => {
		if ((player.connect.remote || player.connect.waiting || player.connect.pending) && !ListeningBar) void import('./ListeningBar.svelte').then((view) => (ListeningBar = view.default));
	});
	let NowPlayingPanel = $state.raw<typeof import('./NowPlayingPanel.svelte').default>();
	const showNowPlaying = $derived(shellQueue.nowPlaying && shellQueue.wide && !expanded && !signedOut && currentTrack !== null);
	$effect(() => {
		if (showNowPlaying && !NowPlayingPanel) void import('./NowPlayingPanel.svelte').then((view) => (NowPlayingPanel = view.default));
	});
	$effect.pre(() => { if (shellQueue.open) shellQueue.nowPlaying = false; });
	onMount(() => {
		void memberSettings.load();
		const wide = matchMedia('(min-width: 800px)');
		const follow = () => { shellQueue.wide = wide.matches; };
		follow();
		wide.addEventListener('change', follow);
		const storage = browserStorage('local');
		media.restoreRepeat(storage);
		media.speed.restore(storage);
		return () => { wide.removeEventListener('change', follow); shellQueue.open = shellQueue.nowPlaying = false; clearMiniPlayerHint(); miniPlayer.destroy(); player.destroy(); };
	});
</script>
<svelte:window onkeydown={(event) => handleAppShortcut(event, player, help)} />
{#snippet queueSlot()}{#if QueuePanel}<QueuePanel />{/if}{/snippet}
{#snippet nowPlayingSlot()}{#if NowPlayingPanel}<NowPlayingPanel />{/if}{/snippet}
{#snippet soundControls(part: 'controls' | 'status')}
	{#if controls}<controls.VolumeControls {...$sound} {part} compact={sticky} onvolumeinput={media.sound.setVolume} ontogglemute={media.sound.toggleMute} />{/if}
{/snippet}
<svelte:document onvisibilitychange={() => { if (document.visibilityState === 'visible') sleepTimer.tick(); }} />
{@render children(showNowPlaying ? nowPlayingSlot : null)}
{#if ListeningBar}<ListeningBar />{/if}
{#if player.device}
	<p class="nt-visually-hidden" role="status" data-testid="player-announcement">{#key player.queueAnnouncement}{queueClosed && player.queueAnnouncement !== spoken ? player.queueAnnouncement.text : ''}{/key}</p>
{/if}
{#snippet connectAction()}
	{#if controls}<controls.ConnectPicker />{/if}
{/snippet}
{#snippet favoriteAction(statusOnly: boolean, compact = false)}
	{#if controls}<controls.CurrentTrackFavorite currentFavorite={player.currentFavorite} snapshot={$queue} {statusOnly} {compact} />{/if}
{/snippet}
{#snippet playbackMenu()}{#if controls}<controls.PlaybackMenuButton />{/if}{/snippet}
{#if ShortcutHelpView}<ShortcutHelpView bind:this={shortcutHelp} actions={appShortcutActions} app trigger={false}
		fallback={() => document.getElementById('nt-player-options')} />{/if}
{#if canPlay}
	<div class="nt-wrap">
		<NativePlayer volumeControls={soundControls} {sticky} {expanded} openNowPlaying={rememberPlayerOpener ? openNowPlaying : undefined} {favoriteAction} {playbackMenu} {connectAction}>
			{#snippet decoder()}
				{#if streamUrl}
					{#if protectedPlay}
						<protectedPlay.view mediaRevision={player.mediaRevision} {streamUrl} play={protectedPlay} {attachNativeAudio} notice={(message) => player.announceQueue(message, true)} />
					{:else}
						<NativeAudio mediaRevision={player.mediaRevision} {streamUrl} {attachNativeAudio} />
					{/if}
				{/if}
			{/snippet}
		</NativePlayer>
		{#if !controls && controlsUnavailable}
			<p role="status">Some playback controls could not load. Reload to try again.</p>
		{/if}
	</div>
{:else if sticky && currentTrack}
	<div class="nt-track-entry nt-wrap" data-testid="mini-player">
		<a id="nt-player-track" href="/now-playing" onclick={rememberPlayerOpener ? openNowPlaying : undefined}>
			{displayTitle(currentTrack)}
			{#if displayArtist(currentTrack)}<span>{' — ' + displayArtist(currentTrack)}</span>{/if}
			<span class="nt-visually-hidden">Now Playing</span>
		</a>
	</div>
{/if}
{#if sticky && canPlay && controls}<controls.PlaybackMenu />{/if}
{#if streamUrl}
	{#if !expanded && !sticky && controls}
		<div class="nt-wrap">
			<controls.PlaybackSpeedControl value={$speedState.rate === null ? null : String($speedState.rate)}
				feedback={$speedState.feedback} onchange={(control) => { control.value = String(speed.set(Number(control.value)) ?? ''); }} />
		</div>
		<section class="nt-wrap" aria-label="Sleep timer">
			<controls.SleepTimerControls {...$sleepTimer} start={sleepTimer.start} cancel={sleepTimer.cancel} />
		</section>
	{/if}
{:else if $sleepTimer.armed}
	<button class="nt-button nt-button--ghost" type="button" data-testid="sleep-timer-cancel" onclick={sleepTimer.cancel}>Cancel sleep timer</button>
	<p data-testid="sleep-timer-status" aria-live="polite">{$sleepTimer.announcement}</p>
{/if}

<style>
	.nt-track-entry {
		position: fixed;
		inset: auto 0 var(--nt-tabbar-h);
		z-index: var(--nt-z-player);
		display: flex;
		align-items: center;
		max-inline-size: none;
		block-size: var(--nt-active-player-h);
		background: var(--nt-bg-raised);
		border-block-start: 1px solid var(--nt-border);
	}
	.nt-track-entry a { color: var(--nt-fg); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
</style>
