<script module lang="ts">
	import { createContext, onMount, tick, untrack, type Snippet } from 'svelte';
	import { subscribeLocalAuthTransition } from '../auth-transition.js';
	import { subscribeAuthFenceInvalidation } from '../auth-fence.js';
	import { browserStorage, LIBRARY_AUTH_TRANSITION_KEY } from '../library/cache.js';
	import { LIBRARY_ACCESS_REFUSED_EVENT } from '../library/refresh.js';
	import { displayArtist, displayTitle } from '../library/order.js';
	import { resolveStreamUrl } from '../library/stream-url.js';
	import { clearMiniPlayerHint } from '../shell/mini-player.js';
	import NativePlayer from './NativePlayer.svelte';
	import PlaybackSpeedControl from './PlaybackSpeedControl.svelte';
	import ShortcutHelp from './ShortcutHelp.svelte';
	import SleepTimerControls from './SleepTimerControls.svelte';
	import VolumeControls from './VolumeControls.svelte';
	import CurrentTrackFavorite from './CurrentTrackFavorite.svelte';
	import { createCurrentTrackFavorite } from './currentTrackFavorite.svelte.js';
	import { appShortcutActions, handleAppShortcut } from './appShortcuts.js';
	import { createPlayerController } from './controller.svelte.js';
	import { registerAppPlayerMount } from './mountedAppPlayer.js';
	import { createQueue, currentTrack as queueCurrentTrack } from './queue.js';
	export const [getAppPlayer, setAppPlayer] = createContext<ReturnType<typeof createPlayerController> &
		{ claimShareEntry?: (restoredQueue?: boolean) => boolean; currentFavorite: ReturnType<typeof createCurrentTrackFavorite> }>();
</script>
<script lang="ts">
	import { PUBLIC_BROWSER_PLAYBACK } from '$app/env/public';
	let { children, claimShareEntry, signedOut, mode = 'inline', openNowPlaying }: {
		children: Snippet;
		claimShareEntry?: (owner: string, restoredQueue: boolean) => boolean;
		signedOut?: boolean;
		mode?: 'inline' | 'sticky' | 'expanded';
		openNowPlaying?: (event: MouseEvent) => void;
	} = $props();
	const sticky = $derived(mode === 'sticky');
	const expanded = $derived(mode === 'expanded');
	let shareOwner: string | undefined;
	const controller = createPlayerController(createQueue([]), { flush: tick }, undefined, PUBLIC_BROWSER_PLAYBACK ? {} : undefined);
	const player = setAppPlayer(Object.assign(controller, { currentFavorite: createCurrentTrackFavorite(controller.queue),
		claimShareEntry: (restoredQueue = false) => claimShareEntry?.(shareOwner ??= crypto.randomUUID(), restoredQueue) ?? true }));
	const { queue, media, media: { seekFeedback, playbackStatus, absoluteSeek } } = player;
	const { speed, speed: { state: speedState } } = media;
	const attachNativeAudio = media.attach;
	const sound = media.sound.state;
	const currentTrack = $derived(queueCurrentTrack($queue));
	const streamUrl = $derived(player.streamFor(currentTrack));
	const sleepTimer = media.sleepTimer;
	function playQueued(id: string): void {
		const snapshot = queue.snapshot;
		const index = snapshot.tracks.findIndex((track) => track.id === id);
		const track = snapshot.tracks[index];
		if (!track) return;
		const source = queue.sourceForQueuedPlay(track.id, resolveStreamUrl(track) || undefined);
		if (source) void media.playSelected(snapshot, index, source);
	}
	let shortcutHelp = $state.raw<ReturnType<typeof ShortcutHelp>>();
	let shortcutScope = $state<HTMLDivElement>();
	function onShortcutKeydown(event: KeyboardEvent) {
		const active = document.activeElement;
		// Require the same player button to own focus and the keydown; native audio keeps its keys.
		if (!streamUrl || !active?.matches('button') || active.closest('dialog') || !event.composedPath().includes(active)) return;
		if (!shortcutScope?.contains(active) && !active.closest('[data-player-shortcut-scope]')) return;
		handleAppShortcut(event, media, shortcutHelp);
	}
	$effect.pre(() => { if (signedOut) untrack(player.purgeAtAuthBoundary); });
	// Retire the decoder before the mounted Library handles the same signal.
	$effect.pre(() => {
		const offAuth = subscribeLocalAuthTransition(player.purgeAtAuthBoundary);
		const listeners = new AbortController();
		const options = { signal: listeners.signal };
		subscribeAuthFenceInvalidation(queue.clearSavedLibraryQueue, listeners.signal);
		window.addEventListener('storage', ({ key }) => key === LIBRARY_AUTH_TRANSITION_KEY && player.purgeAtAuthBoundary(), options);
		window.addEventListener(LIBRARY_ACCESS_REFUSED_EVENT, player.purgeAtAuthBoundary, options);
		return () => { offAuth(); listeners.abort(); };
	});
	// Library's pre-effect disposes route state before player teardown.
	onMount(() => {
		const unregister = registerAppPlayerMount();
		const storage = browserStorage('local');
		media.restoreRepeat(storage);
		media.speed.restore(storage);
		return () => { unregister(); clearMiniPlayerHint(); player.destroy(); };
	});
</script>
<svelte:window onkeydown={onShortcutKeydown} />
{#snippet soundControls(part: 'controls' | 'status')}
	<VolumeControls {...$sound} {part} compact={sticky} onvolumeinput={media.sound.setVolume} ontogglemute={media.sound.toggleMute} />
{/snippet}
<svelte:document onvisibilitychange={() => { if (document.visibilityState === 'visible') sleepTimer.tick(); }} />
{@render children()}
{#snippet favoriteAction(statusOnly: boolean)}<CurrentTrackFavorite currentFavorite={player.currentFavorite} snapshot={$queue} {statusOnly} />{/snippet}
{#if streamUrl || (currentTrack && player.privateListening)}
	<div class="nt-wrap" bind:this={shortcutScope}>
		<NativePlayer {currentTrack} mediaRevision={player.mediaRevision} {streamUrl} {attachNativeAudio} volumeControls={soundControls}
			playbackStatus={streamUrl ? $playbackStatus : 'paused'} playCurrent={media.playCurrent} pauseCurrent={media.pauseCurrent}
			retryCurrent={media.retryCurrent} {sticky} {expanded} {openNowPlaying}
			queue={$queue} previous={media.previousFromTransport} next={() => media.nextFromQueue('system')} {playQueued}
			seekState={$absoluteSeek} seek={media.seek}
			{...$seekFeedback} restartCurrentTrack={media.restart} jumpRelative={media.jump} {favoriteAction} />
		<ShortcutHelp bind:this={shortcutHelp} actions={appShortcutActions} buttonClass="nt-button nt-button--ghost" playerScoped />
	</div>
{:else if sticky && currentTrack}
	<div class="nt-track-entry nt-wrap" data-testid="mini-player">
		<a id="nt-player-track" href="/now-playing" onclick={openNowPlaying}>
			{displayTitle(currentTrack)}
			{#if displayArtist(currentTrack)}<span>{' — ' + displayArtist(currentTrack)}</span>{/if}
			<span class="nt-visually-hidden">Now Playing</span>
		</a>
	</div>
{/if}
{#if streamUrl}
	{#if !expanded}
		<div class="nt-wrap">
			<PlaybackSpeedControl value={$speedState.rate === null ? null : String($speedState.rate)}
				feedback={$speedState.feedback} onchange={(control) => { control.value = String(speed.set(Number(control.value)) ?? ''); }} />
		</div>
		<section class="nt-wrap" aria-label="Sleep timer">
			<SleepTimerControls {...$sleepTimer} start={sleepTimer.start} cancel={sleepTimer.cancel} />
		</section>
	{/if}
{:else if $sleepTimer.armed}
	<button class="nt-button nt-button--ghost" type="button" data-testid="sleep-timer-cancel" onclick={sleepTimer.cancel}>Cancel sleep timer</button>
	<p data-testid="sleep-timer-status" aria-live="polite">{$sleepTimer.announcement}</p>
{/if}

<style>
	.nt-track-entry { display: none; }
	@media (max-width: 799px) {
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
	}
</style>
