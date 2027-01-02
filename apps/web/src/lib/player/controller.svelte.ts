import { fromStore } from 'svelte/store';
import { displayArtist, displayTitle } from '../library/order.js';
import { resolveStreamUrl } from '../library/stream-url.js';
import { clearMiniPlayerHint, setMiniPlayerHint } from '../shell/mini-player.js';
import { validSessionBinding, type AccountSession } from '../auth-fence.js';
import type { PlayId } from '../catalogue/ids.js';
import type { BrowserPlaybackSource } from './browserPlaybackGrant.js';
import type { UnsyncedDevice } from './devicesApi.js';
import type { PlaybackElement } from './playbackElement.js';
import type { createBrowserPlaybackSession, PrivateListeningState } from './browserPlaybackSession.js';
import { createMediaController, type MediaSelection, type PlaybackStatus } from './mediaController.js';
import { clearQueue, currentTrack, isIdentityEnrichment, moveTrack, removeTrack, type QueueState, type SkipTrack, type Track } from './queue.js';
import { createQueueController, type LibrarySources, type MovedTo, type QueueCommitKind } from './queueController.js';

type PlayerEffects = Pick<MediaSelection, 'flush' | 'waitForHidden'>;

type LibraryCommit = {
	sources: LibrarySources;
	isCurrent: () => boolean;
};
type PlaybackSession = ReturnType<typeof createBrowserPlaybackSession>;
type PlaybackBinding = {
	owner: AccountSession;
	binding: string;
	deviceId: string;
	active?: PlaybackSession;
	loading?: Promise<PlaybackSession | undefined>;
};
type GrantLease =
	| { readonly kind: 'none' }
	| { readonly kind: 'current'; readonly source: BrowserPlaybackSource }
	| { readonly kind: 'contested'; readonly source: BrowserPlaybackSource }
	| { readonly kind: 'superseded'; readonly source: BrowserPlaybackSource };

export function createPlayerController(
	initial: QueueState, effects: PlayerEffects, matchesNative?: (audio: PlaybackElement, source: string) => boolean,
	browserPlayback?: { fetchFn?: typeof fetch }, skip?: SkipTrack
) {
	const queue = createQueueController(initial);
	const queueState = fromStore(queue);
	let browserSession: PlaybackBinding | undefined;
	let privateListening = $state.raw<PrivateListeningState>();
	let device = $state.raw<{ id: string; owner: AccountSession; binding: string }>();
	let activeGrant = $state.raw<BrowserPlaybackSource>();
	let lease: GrantLease = { kind: 'none' };
	let reclaim: MediaSelection['reclaim'];
	let offlineResume: (() => boolean) | undefined;
	function setActiveGrant(grant?: BrowserPlaybackSource) {
		activeGrant = grant;
		lease = grant ? { kind: 'current', source: grant } : { kind: 'none' };
	}
	function streamFor(track: Track | null): string {
		if (!browserPlayback) return resolveStreamUrl(track);
		return activeGrant && activeGrant.trackId === track?.id && activeGrant.isCurrent() ? activeGrant.streamUrl : '';
	}
	function retireBrowserPlayback() {
		const previous = browserSession;
		browserSession = undefined;
		previous?.owner.signal.removeEventListener('abort', purgeAtAuthBoundary);
		previous?.active?.dispose();
		setActiveGrant();
		privateListening = undefined;
		device = undefined;
	}
	function registerDevice(owner: AccountSession, binding: string) {
		if (!browserPlayback || destroyed || device || !owner.isCurrent() || !validSessionBinding(binding)) return;
		device = { id: crypto.randomUUID(), owner, binding };
		owner.signal.addEventListener('abort', () => { if (!browserSession && device?.owner === owner) device = undefined; }, { once: true });
	}
	function ensurePlaybackSession() {
		if (!browserSession && device) bindBrowserPlayback(device.owner, device.binding);
	}
	function bindBrowserPlayback(owner: AccountSession, binding: string) {
		if (!browserPlayback || destroyed || queue.purging || !owner.isCurrent() || !validSessionBinding(binding) ||
			(browserSession?.owner === owner && browserSession.binding === binding)) return;
		const idle = browserSession || device?.owner !== owner || device.binding !== binding ? undefined : device;
		if (browserSession) purgeAtAuthBoundary();
		if (destroyed || !owner.isCurrent()) return;
		const id = idle?.id ?? crypto.randomUUID();
		browserSession = { owner, binding, deviceId: id };
		device = idle ?? { id, owner, binding };
		privateListening = { enabled: false, pending: false, feedback: '' };
		owner.signal.addEventListener('abort', purgeAtAuthBoundary, { once: true });
	}
	/** After a purge, only songs that the verified session brings may enter the queue. False if `owner` is not that session. */
	function admitSongs(owner: AccountSession, ids: readonly PlayId[]): boolean {
		if (!awaitingLibrary) return true;
		if (!owner.isCurrent() || browserSession?.owner !== owner) return false;
		for (const id of ids) admitted.add(id);
		return true;
	}
	function loadBrowserSession(entry: PlaybackBinding): Promise<PlaybackSession | undefined> {
		return entry.loading ??= import('./browserPlaybackSession.js').then(({ createBrowserPlaybackSession }) => {
			if (browserSession !== entry || !entry.owner.isCurrent()) return;
			return entry.active = createBrowserPlaybackSession(entry.owner, entry.binding, (state) => {
				if (browserSession === entry) privateListening = state;
			}, browserPlayback?.fetchFn, entry.deviceId);
		}).catch(() => undefined).finally(() => { entry.loading = undefined; });
	}
	async function setPrivateListening(enabled: boolean): Promise<void> {
		const entry = browserSession;
		if (!entry || !privateListening || privateListening.pending) return;
		if (entry.active) return entry.active.setPrivate(enabled);
		privateListening = { ...privateListening, pending: true, feedback: '' };
		const session = await loadBrowserSession(entry);
		if (browserSession !== entry) return;
		const pending = session?.setPrivate(enabled);
		if (pending) return pending;
		privateListening = { enabled: false, pending: false, feedback: 'Could not change private listening.' };
	}
	let queueAnnouncement = $state.raw<Readonly<{ text: string; version: number }>>({ text: '', version: 0 });
	let destroyed = false;
	let accountGeneration = 0;
	let awaitingLibrary = false;
	const admitted = new Set<PlayId>();
	let browseCopyGeneration = 0;
	let browseCopyFeedback = $state.raw<Readonly<{ status: string; fallbackUrl: string | null }>>({ status: '', fallbackUrl: null });
	const browseCopy = {
		get feedback() { return browseCopyFeedback; },
		get generation() { return browseCopyGeneration; },
		invalidate(): number {
			const generation = ++browseCopyGeneration;
			browseCopyFeedback = { status: '', fallbackUrl: null };
			return generation;
		},
		settle(generation: number, status: string, fallbackUrl: string | null): void {
			if (!destroyed && !queue.purging && generation === browseCopyGeneration) browseCopyFeedback = { status, fallbackUrl };
		}
	};
	let besides = false;
	const media = createMediaController(queue, {
		...effects, browseCopy, streamFor, announce: announceQueue,
		commit: (next, source) => commitQueue(next, 'replace', undefined, source),
		reclaim: (reason, play, next) => reclaim?.(reason, play, next),
		retireSuperseded: browserPlayback ? retireSupersededGrant : undefined,
		canResumeOffline: () => !activeGrant?.protectedPlay && (offlineResume?.() ?? true),
		prepare: browserPlayback ? async (id, current, publish, { resume, retry, autoAdvance, retireSuperseded, onMissing, onOffline } = {}) => {
			const entry = browserSession;
			if (!entry) return false;
			const held = lease;
			const before = held.kind === 'none' ? undefined : held.source;
			const playId = retry && before?.trackId === id ? before.playId : undefined;
			if (retry && (!playId || held.kind === 'superseded')) {
				if (held.kind === 'superseded' && before?.trackId === id && current()) onMissing?.('superseded');
				return false;
			}
			const session = entry.active ?? await loadBrowserSession(entry);
			if (!session || browserSession !== entry || !current()) return false;
			if (retry && lease.kind === 'superseded' && lease.source === before) {
				onMissing?.('superseded');
				return false;
			}
			return session.open(id, current, (source) => {
				if (retry && lease.kind === 'contested' && lease.source === before) lease = { kind: 'current', source: lease.source };
				publish(source);
			}, {
				playId, resume, autoAdvance, beside: besides,
				onDispatched: before ? () => {
					if (lease.kind === 'current' && lease.source === before) lease = { kind: 'contested', source: lease.source };
				} : undefined,
				onIssued: before ? (issuedPlayId) => {
					if (lease.kind !== 'none' && lease.source === before && (id !== before.trackId || issuedPlayId !== before.playId)) {
						lease = { kind: 'superseded', source: lease.source };
					}
				} : undefined,
				onOffline: !before?.protectedPlay ? onOffline : undefined,
				onDiscarded: retireSuperseded && before ? () => retireSuperseded(() => {
					const track = currentTrack(queue.snapshot);
					if (activeGrant !== before || track?.id !== before.trackId) return;
					if (retireActiveGrant(track, before.isCurrent)) {
						announceQueue('Playback stopped. Press Play to continue.', true);
					}
				}) : undefined,
				onMissing: retry && before ? (stillCurrent) => {
					if ((lease.kind === 'contested' || lease.kind === 'superseded') && lease.source === before) {
						lease = { kind: 'superseded', source: lease.source };
						if (stillCurrent) onMissing?.('superseded');
					} else if (stillCurrent) {
						onMissing?.('foreign');
					}
				} : undefined
			});
		} : undefined
	}, matchesNative, skip);
	/** A start for which the API has said that there is room beside the devices that play. It is refused once there is none. */
	async function startBeside(start: () => Promise<void> | undefined): Promise<void> {
		besides = true;
		try { await start(); } finally { besides = false; }
	}
	/** What the API would answer to a new start of this track here, or with `resume` to the play that is selected, if there is one. */
	async function mayPlay(trackId: string | undefined, resume = false): Promise<'yes' | 'room' | 'missing' | 'no'> {
		ensurePlaybackSession();
		const entry = browserSession;
		const session = entry && (entry.active ?? await loadBrowserSession(entry));
		if (!session || !trackId || browserSession !== entry) return 'no';
		const held = lease;
		if (resume && (held.kind === 'current' || held.kind === 'contested') && held.source.trackId === trackId) {
			const result = await session.check(trackId, held.source.playId);
			if (browserSession !== entry) return 'no';
			if (result === 'yes' && lease.kind === 'contested' && lease.source === held.source) {
				lease = { kind: 'current', source: held.source };
			}
			if (result !== 'missing' || (held.kind !== 'contested' && lease.kind !== 'superseded') || lease.kind === 'none' || lease.source !== held.source) {
				return result;
			}
			lease = { kind: 'superseded', source: held.source };
		}
		return session.check(trackId);
	}
	/** The same for a new start while device sync gives no answer. It also asks the member's other devices to pause. */
	async function stopOthers(trackId: string | undefined, visit: number): ReturnType<PlaybackSession['stopOthers']> {
		ensurePlaybackSession();
		const entry = browserSession, session = entry && (entry.active ?? await loadBrowserSession(entry));
		return session && trackId && browserSession === entry ? session.stopOthers(trackId, visit) : { free: 'no' };
	}
	/** Tells the start route what this device does while device sync gives no answer. */
	async function report(visit: number, device: UnsyncedDevice): Promise<'heard' | 'stop' | 'unknown'> {
		const session = browserSession?.active, track = currentTrack(queue.snapshot);
		return session && track ? session.report(track.id, visit, device) : 'unknown';
	}
	/** Whether the play that this page opened last, for this song or already for the next one, is still the member's newest. */
	const holdsPlay = async () => browserSession?.active?.holds() ?? 'no';
	const playbackStatus = fromStore(media.playbackStatus);
	const selection = $derived.by(() => {
		const track = currentTrack(queueState.current);
		const streamUrl = streamFor(track);
		return { track, streamUrl, canPlay: !!streamUrl || !!(track && privateListening), protectedPlay: streamUrl ? activeGrant?.protectedPlay : undefined };
	});

	function playQueued(index: number): void {
		const snapshot = queue.snapshot;
		const track = snapshot.tracks[index];
		if (!track) return;
		const source = queue.sourceForQueuedPlay(track.id, resolveStreamUrl(track) || undefined);
		if (source) void media.playSelected(snapshot, index, source);
	}

	function announceQueue(text: string, replay = false): void {
		if (destroyed || queue.purging || (text === queueAnnouncement.text && !replay)) return;
		queueAnnouncement = { text, version: queueAnnouncement.version + Number(replay) };
	}

	let mediaRevision = $state(0);

	function retireNativeHost(): void {
		mediaRevision += 1;
		media.reset();
	}

	function retireActiveGrant(track: Track | null, stillCurrent = () => true): boolean {
		setActiveGrant();
		retireNativeHost();
		media.clearSeekFeedback();
		const retained = !!track && stillCurrent() && currentTrack(queue.snapshot)?.id === track.id && !activeGrant;
		if (retained) media.bindPausedTransport(track);
		return retained;
	}

	function stopPlayback(): void {
		const track = currentTrack(queue.snapshot);
		if (!activeGrant || !track) return;
		retireActiveGrant(track);
	}

	function retireSupersededGrant(): boolean {
		if (lease.kind !== 'superseded') return false;
		retireActiveGrant(currentTrack(queue.snapshot));
		return true;
	}

	function purgeAtAuthBoundary(): void {
		if (destroyed || queue.purging) return;
		accountGeneration += 1;
		retireBrowserPlayback();
		// Svelte can deliver nested queue notifications after the purge returns.
		awaitingLibrary = true;
		admitted.clear();
		queue.purgeAtAuthBoundary(() => {
			browseCopy.invalidate();
			if (queueAnnouncement.text) queueAnnouncement = { ...queueAnnouncement, text: '' };
			mediaRevision += 1;
			media.purgeAtAuthBoundary(clearMiniPlayerHint);
		});
	}

	function destroy(): void {
		if (destroyed) return;
		destroyed = true;
		retireBrowserPlayback();
		queue.destroy();
		browseCopy.invalidate();
		media.destroy();
	}

	function commitQueue(next: QueueState, kind: QueueCommitKind, library?: LibraryCommit, grant?: BrowserPlaybackSource, moved?: MovedTo): boolean {
		if ((library && !library.isCurrent()) || grant?.isCurrent() === false || destroyed || queue.purging ||
			(kind === 'enrich' && !isIdentityEnrichment(queue.snapshot, next)) ||
			(!library && awaitingLibrary && !next.tracks.every(({ id }) => admitted.has(id)))) return false;
		const receipt = queue.begin(next, kind, !!library);
		let version = media.attachmentVersion;
		const isCurrent = () => (!library || library.isCurrent()) && grant?.isCurrent() !== false &&
			queue.isCurrentOperation(receipt) && media.attachmentVersion === version;
		if (library && next === queue.snapshot) {
			queue.publish(next, receipt, library.sources);
			return isCurrent();
		}
		const before = currentTrack(queue.snapshot);
		const after = currentTrack(next);
		const trackChanged = before?.id !== after?.id;
		const rawSourceChanged = trackChanged || before?.streamUrl !== after?.streamUrl;
		if (rawSourceChanged && (kind === 'replace' || kind === 'select')) {
			if (kind === 'replace') browseCopy.invalidate();
			if (!isCurrent()) return false;
			media.clearShareSeek();
			if (!isCurrent()) return false;
		}
		if (rawSourceChanged && (kind === 'replace' || kind === 'remove' || kind === 'select')) {
			media.clearSeekFeedback();
			if (!isCurrent()) return false;
		}
		const nextSource = grant?.streamUrl ?? streamFor(after);
		const canPrepare = browserSession && after && queue.hasLibraryTrack(after.id);
		if (trackChanged || streamFor(before) !== nextSource) {
			media.observeSound();
			if (!isCurrent()) return false;
			const rate = media.speed.observe();
			if (!isCurrent()) return false;
			version += 1;
			retireNativeHost();
			if (!isCurrent()) return false;
			if (!nextSource && !canPrepare) media.sleepTimer.cancel();
			else media.speed.handoff(() => queue.isCurrentOperation(receipt) && queue.snapshot === next &&
				media.attachmentVersion === version + 1 ? rate : null);
		}
		if (kind === 'replace') announceQueue('');
		if (!isCurrent()) return false;
		if (grant || trackChanged) setActiveGrant(grant);
		queue.publish(next, receipt, library?.sources, moved);
		if (isCurrent() && trackChanged && after && canPrepare && !nextSource) media.bindPausedTransport(after);
		if (!isCurrent()) return false;
		const selected = currentTrack(queue.snapshot);
		if (selected) {
			setMiniPlayerHint({ trackId: selected.id, title: displayTitle(selected), artist: displayArtist(selected) });
		} else {
			clearMiniPlayerHint();
		}
		return isCurrent();
	}

	function reconcileLibrary(
		items: Parameters<typeof queue.prepareLibrary>[0], isCurrent: () => boolean,
		beforeCommit?: (queueChanged: boolean) => void
	): boolean {
		const generation = accountGeneration;
		const ownsSnapshot = () => !queue.purging && isCurrent() && !destroyed && generation === accountGeneration;
		if (!ownsSnapshot()) return false;
		const { next, sources } = queue.prepareLibrary(items);
		const { tracks } = queue.snapshot;
		const hasLibrarySongs = items.some((item) => !tracks.some((track) => track === item));
		beforeCommit?.(next !== queue.snapshot);
		if (!commitQueue(next, 'replace', { sources, isCurrent: ownsSnapshot })) return false;
		if (hasLibrarySongs) awaitingLibrary = false;
		return true;
	}

	function replaceQueue(next: QueueState, moved?: MovedTo): boolean {
		return commitQueue(next, 'replace', undefined, undefined, moved);
	}

	function enrichQueue(next: QueueState): boolean {
		if (!commitQueue(next, 'enrich')) return false;
		media.artistsUpdated();
		return true;
	}

	function moveQueuedTrack(from: number, to: number): boolean {
		const state = queue.snapshot;
		const moved = state.tracks[from];
		if (moved === undefined) return false;
		const next = moveTrack(state, from, to);
		if (next === state || !commitQueue(next, 'move', undefined, undefined,
			(at) => at === from ? to : at > from && at <= to ? at - 1 : at < from && at >= to ? at + 1 : at)) return false;
		announceQueue(`${moved.title} moved to ${to + 1} of ${next.tracks.length}`);
		return true;
	}

	function removeQueuedTrack(index: number): boolean {
		const state = queue.snapshot;
		const removed = state.tracks[index];
		if (removed === undefined) return false;
		const next = removeTrack(state, index);
		if (next === state) return false;
		const title = removed.title?.trim() ? removed.title : removed.id;
		if (!commitQueue(next, 'remove', undefined, undefined,
			(at) => at === index ? undefined : at > index ? at - 1 : at)) return false;
		announceQueue(`${title} removed from the queue.`, true);
		return true;
	}

	function clearQueuedTracks(): boolean {
		const state = queue.snapshot;
		const next = clearQueue(state);
		if (next === state || !commitQueue(next, 'clear')) return false;
		announceQueue('Queue cleared.', true);
		return true;
	}

	return {
		moveQueuedTrack, removeQueuedTrack, clearQueuedTracks, playQueued, stopPlayback,
		get selection() { return selection; },
		get transportStatus(): PlaybackStatus { return selection.streamUrl ? playbackStatus.current : 'paused'; },
		streamFor, bindBrowserPlayback, admitSongs, get needsAdmission() { return awaitingLibrary; }, get sessionOwner() { return browserSession?.owner; }, registerDevice, ensurePlaybackSession, get needsBrowserSession() { return !!browserPlayback && !browserSession; },
		get privateListening() { return privateListening; },
		get device() { return device; },
		/** Connect brings the member's playback here when Play finds it elsewhere; returns the undo. */
		reclaimWith(handler: NonNullable<MediaSelection['reclaim']>, canOffline?: () => boolean): () => void {
			reclaim = handler;
			offlineResume = canOffline;
			return () => {
				if (reclaim === handler) {
					reclaim = undefined;
					offlineResume = undefined;
				}
			};
		},
		setPrivateListening, startBeside, mayPlay, stopOthers, report, holdsPlay,
		queue, media, browseCopy, get mediaRevision() { return mediaRevision; },
		get queueAnnouncement() { return queueAnnouncement; }, announceQueue,
		commitQueue: (next: QueueState, kind: QueueCommitKind) => commitQueue(next, kind),
		reconcileLibrary, replaceQueue, enrichQueue, purgeAtAuthBoundary, destroy
	};
}
