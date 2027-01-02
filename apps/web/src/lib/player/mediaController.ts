import { get, writable } from 'svelte/store';
import { emptySeek, readAbsoluteSeek, SEEK_READBACK_TOLERANCE, writeAbsoluteSeek, type AbsoluteSeekState } from './absoluteSeek.js';
import { displayTitle, shortTitle } from '../library/order.js';
import { resolveStreamUrl } from '../library/stream-url.js';
import { createPlayerSleepTimer } from './playerSleepTimer.js';
import { currentTrack, dedupeTracks, mergeTrackIdentity, naturalEndPolicy, nextTrack, previousTrack, selectTrack, withTrackStream, type QueueState, type RepeatMode, type SkipTrack, type Track } from './queue.js';
import type { createQueueController, QueuedPlaySource } from './queueController.js';
import { describeJump, jumpMedia, RELATIVE_JUMP_SECONDS, type JumpDirection } from './relativeJump.js';
import { createAudioGraph, type AudioChannel, type AudioGraph } from './audioGraph.js';
import { createNativeSound } from './nativeSound.js';
import { playbackPrefs } from './playbackPrefs.js';
import { createTransition, type Gate } from './transition.js';
import { claimPlay } from '../latest.js';
import { isShareTimestamp } from './shareTimestamp.js';
import { createPendingShareSeek, type PositionTarget } from './pendingShareSeek.js';
import { createLivePlaybackSpeed } from './livePlaybackSpeed.js';
import { restartIsAvailable } from './restartAvailability.js';
import type { SystemSeekGuard } from './systemSeek.js';
import { bindSystemTransport } from './systemTransport.js';
import { applyMediaSession, clearMediaSession } from './mediaSession.js';
import type { BrowserPlaybackSource } from './browserPlaybackGrant.js';
import { isNativeAudio, type PlaybackElement } from './playbackElement.js';

export type MediaAttachment = { readonly audio: PlaybackElement; playing: boolean; soughtToEnd: boolean | { end: number; seekDuration: number; played: TimeRanges; settled?: number; progressed?: boolean; tailProgress?: boolean } };
export type GrantGatedTransportElement = Omit<PlaybackElement, 'pause'>;
type AuthorizedAttachment = Omit<MediaAttachment, 'audio'> & { readonly channel?: AudioChannel; readonly settledSeconds?: number };
export type PlaybackStatus = 'unavailable' | 'paused' | 'starting' | 'playing' | 'blocked' | 'error' | 'retrying';

type PlayOutcome = 'playing' | 'blocked' | 'error' | undefined;
type QueueAuthority = Pick<ReturnType<typeof createQueueController>,
	'snapshot' | 'subscribe' | 'revision' | 'revoke' | 'isCurrent' | 'purging' | 'sourceForQueuedPlay' | 'entry' | 'withEntry' | 'choices'>;

export type MissingGrantReason = 'foreign' | 'superseded';

export type MediaSelection = {
	commit: (queue: QueueState, grant?: BrowserPlaybackSource) => boolean;
	streamFor?: (track: Track | null) => string;
	prepare?: (trackId: string, isCurrent: () => boolean, publish: (source: BrowserPlaybackSource) => void,
		options?: { resume?: boolean; retry?: boolean; autoAdvance?: boolean; retireSuperseded?: (retire: () => void) => void; onMissing?: (reason: MissingGrantReason) => void; onOffline?: () => void }) => Promise<boolean>;
	canResumeOffline?: () => boolean;
	waitForHidden?: () => Promise<boolean> | undefined;
	retireSuperseded?: () => boolean;
	flush: () => Promise<void>;
	browseCopy: { invalidate: () => void };
	announce: (message: string, replay?: boolean) => void;
	/**
	 * Ask Connect to arrange a start after the previous player stops. A missing play requires corroboration
	 * from another device. A pick brings its own start and what it chose. Undefined if there is no handoff to make.
	 */
	reclaim?: (reason: 'resume' | 'missing' | 'start' | 'pick', play?: () => Promise<void>, next?: Chosen) => Promise<void> | undefined;
};
/** What a press chose, in the queue as it is by now. Undefined once the member has taken that out. */
export type Chosen = () => QueueState | undefined;
/**
 * The last press here, written down as it is made: whether it asked for music, and how many pauses and picks there were by then.
 * Work that waited compares it with the one it began from. `done` is the start that this press made by itself, without Connect.
 */
export type Press = { readonly plays: boolean; readonly pauses: number; readonly picks: number; done?: Promise<void> };

const REPEAT_KEY = 'nntune:library-repeat:v1';
const PREVIOUS_RESTART_SECONDS = 3;
const CALLBACK_ERROR_NAMES = new Set([
	'Error', 'TypeError', 'RangeError', 'ReferenceError', 'SyntaxError', 'URIError', 'EvalError',
	'DOMException', 'AbortError', 'TimeoutError'
]);

// Native played snapshots are static and normalized (ordered, disjoint, non-touching ranges).
function playedNewTail(before: TimeRanges, after: TimeRanges, end: number, duration: number): boolean {
	for (let i = 0, j = 0; i < (after?.length ?? 0); i++) {
		const start = Math.max(end, after.start(i)), stop = Math.min(duration, after.end(i));
		while (before && j < before.length && before.end(j) <= start) j++;
		if (stop > start && (!before || j === before.length || before.start(j) > start || before.end(j) < stop)) return true;
	}
	return false;
}

function describeRestart(words: string, title: string): string {
	const suffix = ` ${title}.`;
	if (words.length + suffix.length <= 99) return `${words}${suffix}`;
	let end = 97 - words.length;
	// Never cut between the halves of a surrogate pair.
	const last = title.charCodeAt(end - 1);
	if (last >= 0xd800 && last <= 0xdbff) end -= 1;
	return `${words} ${title.slice(0, end)}…`;
}

const mountedAudio = new WeakSet<PlaybackElement>();
const nativeIsConnected = typeof Node === 'undefined' ? undefined : Object.getOwnPropertyDescriptor(Node.prototype, 'isConnected')?.get;
const nativeGetAttribute = typeof Element === 'undefined' ? undefined : Element.prototype.getAttribute;

function matchesNativeSource(audio: PlaybackElement, source: string): boolean {
	if (audio.selfRendered) return audio.isConnected && audio.getAttribute('src') === source;
	return nativeIsConnected?.call(audio) === true && nativeGetAttribute?.call(audio, 'src') === source;
}

/**
 * Starts the element and waits until it plays. WebKit can play on below HAVE_FUTURE_DATA, and a play() called then never
 * settles, so a song that moves on by itself counts as started too.
 */
async function startElement(audio: GrantGatedTransportElement, play: PlaybackElement['play']): Promise<void> {
	const watch = new AbortController(), { signal } = watch;
	const moved = new Promise<void>((resolve) => {
		let last: number | undefined;
		audio.addEventListener('seeking', () => { last = undefined; }, { signal });
		audio.addEventListener('timeupdate', () => {
			const from = last;
			last = audio.paused || audio.ended || audio.seeking ? undefined : audio.currentTime;
			if (from !== undefined && last !== undefined && last > from) resolve();
		}, { signal });
	});
	try {
		await Promise.race([play.call(audio), moved]);
	} finally {
		watch.abort();
	}
}

/** The same start for a queue that was edited while its grant was on the way. Undefined if the edit left nothing to start. */
type Edited = () => (() => Promise<void>) | undefined;

type EndSuccessor = { trackId: string; queue: QueueState; index: number; base: QueueState; evidence: QueuedPlaySource };

export function createMediaController(
	queue: QueueAuthority, selection?: MediaSelection, matchesNative = matchesNativeSource, skip?: SkipTrack, graph: AudioGraph = createAudioGraph()
) {
	let current: (MediaAttachment & { listeners: AbortController; channel?: AudioChannel; settledSeconds?: number }) | undefined;
	let pausedTransport: AbortController | undefined;
	const retired = new Set<HTMLAudioElement>();
	let attachmentVersion = 0;
	let endGeneration = 0;
	let playIntent = 0;
	let pauses = 0;
	let press: Press = { plays: false, pauses: 0, picks: 0 };
	const pressed = (kind: 'play' | 'pause' | 'pick') => {
		press = { plays: kind !== 'pause', pauses: press.pauses + Number(kind === 'pause'), picks: press.picks + Number(kind === 'pick') };
	};
	const starts = (done: Promise<void>) => press.done = done;
	/** `awaited`: this start is still coming, also when it has to begin again for an edited queue. */
	let pendingGrant: { trackId: string; retry: boolean; advisory: boolean; autoAdvance: boolean; intent: number; position: number; version: number; choices: QueueAuthority['choices']; awaited: () => boolean; atEnd?: () => boolean; edited?: Edited; stepped?: boolean; approved?: boolean; replayPick?: () => Promise<void>; fromPlay: boolean } | undefined;
	/** Takes down the song whose play the API has replaced with one that an edit left unused. It waits for the start that follows the edit. */
	let retireReplaced: (() => void) | undefined;
	let pendingPlay: { result: Promise<PlayOutcome>; finish: (outcome: PlayOutcome) => void } | undefined;
	const playbackStatus = writable<PlaybackStatus>('unavailable');
	const sound = createNativeSound();
	const repeat = writable<RepeatMode>('off');
	const seekFeedback = writable({ restartCanSeek: false, restartStatus: '', restartStatusVersion: 0,
		jumpStatus: '', jumpStatusVersion: 0 });
	const absoluteSeek = writable<AbsoluteSeekState>(emptySeek);
	let seekAnchor = 0;
	let lastJumpTarget: number | undefined;
	let destroyed = false;
	let positionIntent = 0;
	const pendingShare = createPendingShareSeek();
	let deferredShare: { intent: number; target: PositionTarget; current: () => boolean } | undefined;
	let applyingShare: { revision: number; retry: boolean } | undefined;
	let positioning = false;
	let nextPosition: (() => void) | undefined;
	let retryArtistEnd: (() => void) | undefined;
	let pendingReconnect: { audio: PlaybackElement; abort: () => void } | undefined;

	function cancelPendingReconnect(audio?: PlaybackElement): void {
		if (!pendingReconnect || (audio && pendingReconnect.audio !== audio)) return;
		const active = pendingReconnect;
		pendingReconnect = undefined;
		active.abort();
	}

	const handledPauses = new WeakSet<Event>();
	function pause(audio: Pick<PlaybackElement, 'pause' | 'paused'> | undefined): Event | void {
		if (audio && !audio.paused && !transition.keeps(audio as PlaybackElement)) return audio.pause();
	}

	/** The browser shows its system controls only while an element holds a song, so a retired one keeps its song for now. */
	function keepRetired(audio: PlaybackElement | undefined): void {
		if (audio && isNativeAudio(audio)) retired.add(audio);
	}

	/** The browser's own system Play resumes a paused element, even one that has left the page. */
	function releaseRetired(): void {
		for (const audio of retired) {
			if (transition.keeps(audio)) continue;
			retired.delete(audio);
			try {
				audio.removeAttribute('src');
				audio.load();
			} catch {}
		}
	}

	const streamFor = selection?.streamFor ?? resolveStreamUrl;
	const selectedSource = () => streamFor(currentTrack(queue.snapshot));
	const clearShareSeek = () => { deferredShare = undefined; pendingShare.clear(); };
	const sleepTimer = createPlayerSleepTimer(() => pauseCurrent(), () => !destroyed && !queue.purging && !!selectedSource());

	function settlePlay(outcome?: PlayOutcome): void {
		pendingPlay?.finish(outcome);
		pendingPlay = undefined;
	}

	function invalidatePlay(): void {
		retryArtistEnd = undefined;
		++playIntent;
		cancelPendingReconnect();
		settlePlay();
	}

	function readPlayback(
		audio: GrantGatedTransportElement, matches: () => boolean, active: PlaybackStatus, stopped: PlaybackStatus = 'paused'
	): PlaybackStatus | undefined {
		const state = audio.error ? 'error' : audio.paused || audio.ended ? stopped : active;
		if (!matches()) return;
		playbackStatus.set(state);
		return state;
	}

	function transportTarget(): { audio: GrantGatedTransportElement; attachment: AuthorizedAttachment; matches: (ownsIntent?: () => boolean) => boolean } | undefined {
		const attachment = current;
		const source = selectedSource();
		if (!attachment || !source) return;
		const audio: GrantGatedTransportElement = attachment.audio;
		const matches = (ownsIntent = () => true) => matchesSource(attachment.audio, source, () =>
			current === attachment && !destroyed && !queue.purging && selectedSource() === source && ownsIntent());
		return { audio, attachment, matches };
	}

	const speed = createLivePlaybackSpeed(transportTarget);

	const grantBusy = () => pendingGrant !== undefined && !pendingGrant.advisory;
	const hasEnded = () => current?.audio.ended === true;
	/** Without a new grant, the old song's play is over for the API, so Play has to open another one. */
	function settleReplaced(): void {
		if (grantBusy()) return;
		const retire = retireReplaced;
		retireReplaced = undefined;
		retire?.();
	}
	const transition = createTransition<EndSuccessor>({
		outgoing() {
			const target = transportTarget();
			return target?.matches() && current && isNativeAudio(current.audio) ? { audio: current.audio, channel: current.channel } : undefined;
		},
		plan() {
			if (!selection?.prepare || destroyed || queue.purging) return;
			const base = queue.snapshot;
			const result = naturalEndPolicy(base, { repeat: get(repeat), radioActive: false, continueRadio: false,
				sleepComplete: sleepTimer.wouldStopAtEnd(), playing: true, validEnd: true, skip });
			const track = currentTrack(result.queue);
			const evidence = track && queue.sourceForQueuedPlay(track.id);
			if (result.action !== 'play' || !track || !evidence || track.id === currentTrack(base)?.id) return;
			return { trackId: track.id, queue: result.queue, index: result.queue.currentIndex, base, evidence };
		},
		async grant(plan, still, refused) {
			let granted: BrowserPlaybackSource | undefined;
			await preparePlay(plan.trackId, () => still() && plan.evidence.isCurrent(), async (source) => { granted = source; },
				{ autoAdvance: true, advisory: refused });
			return granted;
		},
		switchTo(plan, grant, gate) {
			if (queue.snapshot !== plan.base || !transportTarget()?.matches()) return false;
			const result = naturalEndPolicy(plan.base, { repeat: get(repeat), radioActive: false, continueRadio: false,
				sleepComplete: sleepTimer.observeEnd(true), playing: true, validEnd: true, skip });
			if (result.action !== 'play' || currentTrack(result.queue)?.id !== grant.trackId) return false;
			void playSelected(result.queue, result.queue.currentIndex, grant, '', grant, gate);
			return currentTrack(queue.snapshot)?.id === grant.trackId;
		}
	}, { crossfadeSeconds: () => playbackPrefs.get().crossfadeSeconds });

	async function startCurrent(retry: boolean, recoverPosition = false, accepted?: () => void): Promise<void> {
		void graph.wake();
		const target = transportTarget();
		if (!target || pendingPlay) return;
		const { audio, matches } = target;
		const trackId = retry ? currentTrack(queue.snapshot)?.id : undefined;
		const sameTrack = () => !retry || currentTrack(queue.snapshot)?.id === trackId;
		const previousIntent = playIntent;
		if (!matches() || (retry ? get(playbackStatus) !== 'error' || !audio.error
			: audio.error || (!audio.paused && !audio.ended)) ||
			!matches(() => playIntent === previousIntent && sameTrack())) return;
		accepted?.();
		if (trackId && selection?.prepare && !recoverPosition) {
			const { attachment, duration, elapsed, seeking } = get(absoluteSeek);
			const seconds = attachment === attachmentVersion && duration > 0 && !seeking ? elapsed : audio.currentTime;
			const reopened = reopenSuperseded(target, seconds);
			if (reopened) return reopened;
			return preparePlay(trackId, matches, () => startCurrent(true, true), {
				retry: true,
				onSuperseded: () => reopenSuperseded(target, seconds)
			});
		}
		++playIntent;
		cancelPendingReconnect();
		if (retry) ++endGeneration;
		let finish!: (outcome: PlayOutcome) => void;
		const result = new Promise<PlayOutcome>((resolve) => { finish = resolve; });
		const attempt = pendingPlay = { result, finish };
		const matchesAttempt = () => matches(() => pendingPlay === attempt && sameTrack());
		let state: PlaybackStatus | undefined;
		try {
			playbackStatus.set(retry ? 'retrying' : 'starting');
			if (retry) {
				const load = audio.load;
				const stillFailed = audio.error !== null;
				if (!matchesAttempt()) return;
				if (!stillFailed) {
					readPlayback(audio, matchesAttempt, 'starting');
					return;
				}
				const rateTarget = { audio, matches: matchesAttempt };
				const liveRate = speed.read(rateTarget);
				const seconds = recoverPosition ? target.attachment.settledSeconds ?? audio.currentTime : undefined;
				const restore = trackId && seconds !== undefined && isShareTimestamp(seconds) ?
					captureShareSeek(++positionIntent, { trackId, seconds, restore: true }, matches) : undefined;
				if (!matchesAttempt()) return;
				load.call(audio);
				restore?.();
				speed.reapply(rateTarget, liveRate); // load() resets playbackRate.
				if (!matchesAttempt()) return;
			}
			const play = audio.play;
			if (!matchesAttempt()) return;
			await startElement(audio, play);
			if (matchesAttempt()) state = readPlayback(audio, matchesAttempt, 'playing');
		} catch (error) {
			if (!matchesAttempt()) return;
			const interrupted = error instanceof DOMException && error.name === 'AbortError' && !audio.error;
			let matchesOutcome = matchesAttempt;
			if (interrupted) {
				if (retry && !matchesAttempt()) return;
				invalidatePlay();
				const intent = playIntent;
				matchesOutcome = retry ? () => matches(() => playIntent === intent && sameTrack()) : matches;
			}
			state = readPlayback(audio, matchesOutcome, 'starting', interrupted ? 'paused' : 'blocked');
		} finally {
			if (pendingPlay === attempt) settlePlay(state === 'playing' || state === 'blocked' || state === 'error' ? state : undefined);
		}
	}

	function reopenSuperseded(
		target: ReturnType<typeof transportTarget>,
		position?: number,
		refused?: () => Promise<void> | undefined
	): Promise<void> | undefined {
		if (!selection?.retireSuperseded) return;
		const track = currentTrack(queue.snapshot);
		const seconds = position ?? (target && !target.audio.ended ? target.audio.currentTime : 0);
		if (!selection.retireSuperseded()) return;
		if (track && Number.isFinite(seconds) && seconds > 0) {
			captureShareSeek(++positionIntent, { trackId: track.id, seconds }, () => !destroyed && !queue.purging);
		}
		return playCurrent(refused);
	}

	/** Find the selected entry again after any further queue edits. */
	function startSelected(base: QueueState, fromPlay: boolean): Edited {
		const entry = queue.entry(base);
		const again: Edited = () => {
			const now = queue.withEntry(entry), selected = now && currentTrack(now);
			const evidence = selected && queue.sourceForQueuedPlay(selected.id);
			return now && evidence ? () => playSelected(now, now.currentIndex, evidence, '', undefined, undefined, again, fromPlay) : undefined;
		};
		return again;
	}

	/**
	 * Resume only while this tab holds playback. Otherwise call the refusal handler to reclaim it.
	 * Without a grant, wait for the other device to stop before starting afresh. `accepted` runs once this is known to do something.
	 */
	function playCurrent(refused?: () => Promise<void> | undefined, allowOffline = !refused, accepted?: () => void): Promise<void> {
		if (selection?.prepare) {
			// A Pause invalidates the approval, but a subsequent Play still belongs to the pending pick.
			const pick = pendingGrant;
			if (accepted && !press.plays && pick?.replayPick && !pick.approved && pick.choices === queue.choices &&
				pick.version === attachmentVersion && pick.position === positionIntent && !pick.stepped) {
				accepted();
				return pick.replayPick();
			}
			if (current?.audio.paused || hasEnded()) settleReplaced();
			const base = queue.snapshot;
			const id = currentTrack(base)?.id;
			if (!selectedSource()) {
				const start = startSelected(base, true)();
				if (start) {
					accepted?.();
					const held = !refused && selection.reclaim?.('start');
					if (held) return held;
					const done = start();
					return accepted ? starts(done) : done;
				}
			} else if (id) {
				const held = !refused && selection.reclaim?.('resume');
				if (held) {
					accepted?.();
					return held;
				}
				const target = transportTarget();
				if (target && (target.audio.paused || target.audio.ended) && !target.audio.error) {
					if (opening()) return Promise.resolve();
					accepted?.();
					const done = preparePlay(id, target.matches, () => startCurrent(false), {
						onSuperseded: () => reopenSuperseded(target, undefined, refused),
						fromPlay: true,
						retry: true,
						refused: refused ?? (() => selection.reclaim?.('missing')),
						offline: allowOffline && selection.canResumeOffline?.() ? () => startCurrent(false) : undefined
					});
					return accepted ? starts(done) : done;
				}
			}
		}
		return startCurrent(false, false, accepted);
	}

	function pauseCurrent(accepted?: () => void): void {
		if (destroyed || queue.purging) return;
		const attachment = current;
		const target = transportTarget();
		if (target && !target.matches()) return;
		accepted?.();
		invalidatePlay();
		pauses += 1;
		endGeneration += 1;
		transition.settle();
		if (!attachment) return;
		if (!target) {
			if (get(playbackStatus) === 'unavailable') return;
			pause(attachment.audio);
			attachment.playing = false;
			readPlayback(attachment.audio, () => current === attachment, 'playing');
			return;
		}
		const intent = playIntent;
		const ownsPause = () => target.matches(() => playIntent === intent);
		const notification = pause(attachment.audio);
		if (!ownsPause()) return;
		// Pause has already invalidated the old intent. Its queued event must not
		// invalidate a newer Play while the resume grant still leaves audio paused.
		if (notification) handledPauses.add(notification);
		if (attachment.audio.paused || attachment.audio.ended) attachment.playing = false;
		readPlayback(attachment.audio, ownsPause, get(playbackStatus));
	}

	/** Starts what the member picks, or lets Connect do that in its turn. That can take a while, so `again` finds the pick in the queue
	 * of that moment. A pick that `brings` other songs drops when an edit comes while it opens: starting again would put its list back
	 * over the edit. */
	function startPick(
		chosen: QueueState, source: QueuedPlaySource, start: (next: QueueState, source: QueuedPlaySource, edited?: Edited) => Promise<void>,
		again: (now: QueueState) => QueueState | undefined, kind: 'pick' | 'play' = 'play', brings = false
	): Promise<void> {
		pressed(kind);
		const base = queue.snapshot;
		const pick = () => queue.snapshot === base ? chosen : again(queue.snapshot);
		const startNow: Edited = () => {
			const next = pick(), target = next && currentTrack(next);
			const evidence = next === chosen && source.isCurrent() ? source
				: target && queue.sourceForQueuedPlay(target.id, resolveStreamUrl(target) || undefined);
			return next && evidence ? () => begin(next, evidence) : undefined;
		};
		const begin = (next: QueueState, evidence: QueuedPlaySource) => {
			const before = pendingGrant;
			const done = start(next, evidence, brings ? undefined : startNow);
			if (kind === 'pick' && pendingGrant && pendingGrant !== before) pendingGrant.replayPick = replay;
			return done;
		};
		const resume = async () => { await startNow()?.(); };
		const replay = () => selection?.reclaim?.('pick', resume, pick) ?? starts(resume());
		return selection?.reclaim?.('pick', resume, pick) ?? starts(begin(chosen, source));
	}

	/** Play was pressed, or the song before has ended, and the start that this asked for has no answer yet. */
	const opening = () => grantBusy() && pendingGrant?.intent === playIntent;

	/** Selects another song. A start that is still on its way then goes on with that song, like after an edit, so that no Play is lost. */
	function selectStep(select: () => void): void {
		const before = queue.snapshot, choices = queue.choices, request = opening() ? pendingGrant : undefined;
		select();
		// An explicit Play also follows a step to another copy of the same song.
		if (request && pendingGrant === request && queue.snapshot !== before &&
			(currentTrack(queue.snapshot)?.id !== currentTrack(before)?.id || (request.fromPlay && queue.choices !== choices))) Object.assign(request, {
			intent: playIntent, position: positionIntent, version: attachmentVersion, choices: queue.choices, autoAdvance: false, stepped: true, edited: startSelected(queue.snapshot, request.fromPlay)
		});
	}

	/** The step from the entry that was current at the press, wherever that one is now. */
	function stepFrom(base: QueueState, step: (state: QueueState, skip?: SkipTrack) => QueueState): Chosen {
		const entry = queue.entry(base);
		return () => {
			const from = queue.withEntry(entry), next = from && step(from, skip);
			return next === from ? undefined : next;
		};
	}

	function playingFrom(base: QueueState): boolean {
		const transport = selection?.prepare && transportTarget();
		return !!transport && !transport.audio.paused && !transport.audio.ended && !transport.audio.error &&
			transport.matches(() => queue.snapshot === base);
	}

	type NextOrigin = 'button' | 'system';
	let waitingNext: { base: QueueState; latest: () => boolean; presses: NextOrigin[] } | undefined;

	function nextFromQueue(origin: NextOrigin = 'button'): void {
		const base = queue.snapshot;
		if (!selection || base.currentIndex < 0 || base.currentIndex >= base.tracks.length - 1) return;
		// A step ignored during a grant must not take the turn of a waiting Play.
		if (grantBusy() && !pendingGrant?.approved && playingFrom(base)) return;
		// Share the deadline, but keep each step unless another control took over.
		if (waitingNext?.base === base && waitingNext.latest()) {
			waitingNext.presses.push(origin);
			return;
		}
		const waiting = selection.waitForHidden?.();
		if (waiting) {
			const batch = waitingNext = { base, latest: claimPlay(false), presses: [origin] };
			void waiting.then((sameListener) => {
				if (waitingNext === batch) waitingNext = undefined;
				if (!sameListener || !batch.latest() || queue.snapshot !== base) return;
				// Active playback needs one grant for the final song. Opening Play follows each selection.
				if (playingFrom(base)) return advanceFromQueue(origin, batch.presses.length);
				for (const press of batch.presses) {
					const before = queue.snapshot;
					advanceFromQueue(press);
					if (queue.snapshot === before) break;
				}
			});
			return;
		}
		advanceFromQueue(origin);
	}

	function advanceFromQueue(origin: NextOrigin, count = 1): void {
		if (!selection) return;
		transition.settle();
		const base = queue.snapshot;
		const step = (state: QueueState, hidden?: SkipTrack) => {
			for (let i = 0; i < count; i++) {
				const next = nextTrack(state, hidden);
				if (next === state) break;
				state = next;
			}
			return state;
		};
		const next = step(base, skip);
		if (next === base) return;
		if (playingFrom(base)) {
			// Keep reporting the start to Connect while native play() settles, but let Next supersede it.
			if (grantBusy() && !pendingGrant?.approved) return;
			const target = currentTrack(next);
			const source = target && queue.sourceForQueuedPlay(target.id);
			if (!source?.isCurrent()) return;
			claimPlay();
			void graph.wake();
			return void startPick(next, source, (to, _source, edited) => prepareQueueStep(to, step, { edited }), stepFrom(base, step));
		}
		if (queue.snapshot !== base) return;
		selectStep(() => {
			if (origin === 'system') navigateQueue(nextTrack);
			else commitStep(next);
		});
	}

	function commitStep(next: QueueState): void {
		if (selection?.commit(next)) claimPlay();
	}

	function navigateQueue(step: typeof nextTrack): void {
		if (!selection) return;
		const base = queue.snapshot;
		const sourceFor = (track: Track) => queue.sourceForQueuedPlay(track.id, resolveStreamUrl(track) || undefined);
		const next = step(base, (track) => skip?.(track) || (!selection.prepare && sourceFor(track)?.streamUrl === ''));
		if (next === base) return;
		const target = currentTrack(next);
		if (!target) return;
		const source = sourceFor(target);
		if (selection.prepare && source?.isCurrent()) return commitStep(next);
		if (!source?.streamUrl || !source.isCurrent()) return;
		if (target.streamUrl === source.streamUrl) commitStep(next);
		else {
			const tracks = [...next.tracks];
			tracks[next.currentIndex] = withTrackStream(target, source.streamUrl);
			commitStep({ ...next, tracks });
		}
	}

	function previousFromTransport(): void {
		transition.settle();
		const transport = selection?.prepare ? transportTarget() : undefined;
		const selectPrevious = () => selectStep(() => navigateQueue(previousTrack));
		if (!transport) return selectPrevious();
		const base = queue.snapshot;
		const { audio, matches } = transport;
		const sameQueue = () => queue.snapshot === base;
		if (!matches(sameQueue)) return;
		const playing = !audio.paused && !audio.ended && !audio.error;
		const position = audio.currentTime;
		if (!matches(sameQueue)) return;
		if (!playing) return selectPrevious();
		if (position >= PREVIOUS_RESTART_SECONDS) return restart();
		if (grantBusy()) return;
		const previous = previousTrack(base, skip);
		if (previous === base) return;
		const target = currentTrack(previous);
		const source = target && queue.sourceForQueuedPlay(target.id);
		if (!source?.isCurrent()) return;
		claimPlay();
		void startPick(previous, source, (to, _source, edited) => prepareQueueStep(to, previousTrack, { retireSuperseded: true, edited }), stepFrom(base, previousTrack));
	}

	async function prepareQueueStep(
		next: QueueState, step: (state: QueueState, skip?: SkipTrack) => QueueState | undefined,
		options: { isCurrent?: () => boolean; autoAdvance?: boolean; failureMessage?: string; retireSuperseded?: boolean; edited?: Edited } = {}
	): Promise<void> {
		const target = currentTrack(next);
		const source = target && queue.sourceForQueuedPlay(target.id);
		if (!target || !source) return;
		const revision = queue.revision, intent = playIntent, position = positionIntent, version = attachmentVersion;
		const stillValid = () => !destroyed && queue.isCurrent(revision) && source.isCurrent() &&
			intent === playIntent && position === positionIntent && version === attachmentVersion && (options.isCurrent?.() ?? true);
		// Identity enrichment or a hide can change which track the step selects without changing revision.
		const picked = () => {
			const updated = step(queue.snapshot, skip);
			return updated && currentTrack(updated)?.id === target.id ? updated : undefined;
		};
		let advanced = false;
		await preparePlay(target.id, () => {
			if (!stillValid()) return false;
			const live = queue.snapshot;
			const updated = step(live, skip);
			return updated !== undefined && (updated !== live || currentTrack(updated)?.id === target.id);
		}, async (grant) => {
			const updated = picked();
			if (updated) {
				advanced = true;
				return playSelected(updated, updated.currentIndex, grant, '', grant);
			}
			grant.protectedPlay?.close();
		}, { ...options, wanted: () => picked() !== undefined });
		if (advanced || grantBusy() || !stillValid()) return;
		const live = queue.snapshot;
		const updated = step(live, skip);
		if (updated && updated !== live && currentTrack(updated)?.id !== target.id) {
			return prepareQueueStep(updated, step, options);
		}
	}

	/**
	 * A press here takes a turn, so that a Play that still waits gives way to it. Connect's own calls, for what was asked for
	 * before or somewhere else, are not `asked` and take none.
	 */
	const take = (kind: 'play' | 'pause') => { pressed(kind); claimPlay(kind === 'play'); };
	const controls = {
		playCurrent: (refused?: () => Promise<void> | undefined, allowOffline?: boolean, asked = !refused) => playCurrent(refused, allowOffline, asked ? () => take('play') : undefined),
		pauseCurrent: (asked = true) => pauseCurrent(asked ? () => take('pause') : undefined)
	};
	const queueTransport = { ...controls, onNext: () => nextFromQueue('system'), onPrevious: previousFromTransport };

	function clearJumpFeedback(): void {
		const feedback = get(seekFeedback);
		if (feedback.jumpStatus) seekFeedback.set({ ...feedback, jumpStatus: '' });
	}

	function clearSeekFeedback(): void {
		lastJumpTarget = undefined;
		seekFeedback.update((feedback) => ({ ...feedback, restartCanSeek: false, restartStatus: '', jumpStatus: '' }));
	}

	function observeSeeking(audio: PlaybackElement, matches: () => boolean): void {
		if (!matches()) return;
		const target = lastJumpTarget;
		if (target !== undefined) {
			try {
				if (Math.abs(audio.currentTime - target) <= 0.05) return;
			} catch {}
		}
		if (!matches() || lastJumpTarget !== target) return;
		lastJumpTarget = undefined;
		clearJumpFeedback();
	}

	function retire(): PlaybackElement | undefined {
		pausedTransport?.abort();
		const previous = current;
		cancelPendingReconnect(previous?.audio);
		current = undefined;
		attachmentVersion += 1;
		previous?.listeners.abort();
		invalidatePlay();
		absoluteSeek.set({ ...emptySeek, attachment: attachmentVersion });
		playbackStatus.set('unavailable');
		speed.retire();
		if (!previous || !transition.keeps(previous.audio)) {
			transition.settle();
			previous?.channel?.disconnect();
		}
		keepRetired(previous?.audio);
		return previous?.audio;
	}

	function reset(): void {
		pause(retire());
	}

	function purgeAtAuthBoundary(clearHint: () => void): void {
		sleepTimer.cancel();
		clearShareSeek();
		positionIntent += 1;
		nextPosition = undefined;
		const audio = retire();
		try {
			clearHint();
			clearSeekFeedback();
		} finally {
			try { pause(audio); } catch {}
			releaseRetired();
		}
	}

	async function preparePlay(trackId: string, isEligible: () => boolean, publish: (source: BrowserPlaybackSource) => Promise<void>,
		{ retry, autoAdvance, retireSuperseded, failureMessage = 'Could not start playback.', advisory, refused, offline, wanted, edited, onSuperseded, fromPlay = false }:
		{ retry?: boolean; autoAdvance?: boolean; retireSuperseded?: boolean; failureMessage?: string; advisory?: () => void;
			refused?: () => Promise<void> | undefined; offline?: () => Promise<void> | undefined; wanted?: () => boolean; edited?: Edited; fromPlay?: boolean; onSuperseded?: () => Promise<void> | undefined } = {}) {
		if (!selection?.prepare || destroyed || queue.purging || !isEligible()) return;
		const { revision } = queue;
		const sameIntent = () => !destroyed && !queue.purging && pendingGrant === request &&
			request.intent === playIntent && request.position === positionIntent && request.version === attachmentVersion;
		const current = (): boolean => sameIntent() && queue.isCurrent(revision) && isEligible() && (!request.atEnd || request.atEnd());
		// An edit makes this grant one for another queue, but the member still expects the music to go on.
		// Going to another copy of the same song keeps the attachment, but it is a newer choice and not an edit.
		const followEdit = () => sameIntent() && !queue.isCurrent(revision) && queue.choices === request.choices ? request.edited?.() : undefined;
		let playback: Promise<void> | undefined, declined = false, missing: MissingGrantReason | undefined, unreachable = false, follow: ReturnType<typeof followEdit>;
		const request: NonNullable<typeof pendingGrant> = {
			trackId, retry: retry === true, advisory: advisory !== undefined, autoAdvance: autoAdvance === true,
			intent: playIntent, position: positionIntent, version: attachmentVersion, choices: queue.choices, edited, fromPlay,
			awaited: () => current() || (!playback && !!followEdit())
		};
		pendingGrant = request;
		try {
			const accepted = await selection.prepare(trackId, current, (grant) => {
				request.approved = true;
				// The resume grant is complete. Native play() can still be pending at
				// ended, when the next track needs its own grant.
				if (retry && pendingGrant === request) pendingGrant = undefined;
				playback = publish(grant);
			}, {
				resume: retry && fromPlay, retry, autoAdvance, onMissing: (reason) => { missing = reason; },
				onOffline: offline ? () => { unreachable = true; } : undefined,
				retireSuperseded: retireSuperseded || advisory ? (retire) => {
					const own = pendingGrant === request && !request.advisory;
					if (own && !followEdit()) retire();
					// After the end, the start for the edited queue can already wait behind this one.
					else if (own || hasEnded()) retireReplaced = retire;
				} : undefined
			});
			declined = !accepted && current() && (!wanted || wanted());
			if (!accepted && (edited || request.stepped)) follow = followEdit();
			if (declined && advisory) advisory();
			await playback;
		} finally { if (pendingGrant === request) pendingGrant = undefined; }
		if (follow) {
			await follow();
			return settleReplaced();
		}
		// Only a missing play can require a new grant. A lone device may still resume its loaded song while offline; HTTP refusals leave it paused.
		if (declined && !advisory) await ((missing === 'superseded' && onSuperseded?.()) || (missing === 'foreign' && refused?.()) || (unreachable && offline?.()) || selection.announce(failureMessage, true));
	}

	async function playSelected(
		base: QueueState, index: number, source: QueuedPlaySource, suffix = '', grant?: BrowserPlaybackSource, gate?: Gate, edited?: Edited, fromPlay = false
	): Promise<void> {
		if (!selection || queue.purging) return;
		void graph.wake();
		if (!gate) transition.settle();
		const target = base.tracks[index];
		if (!target || destroyed || !source.isCurrent()) return;
		if (selection.prepare && !grant) return preparePlay(target.id, source.isCurrent, (issued) => playSelected(base, index, issued, suffix, issued), { edited, fromPlay });
		const { streamUrl } = source;
		const liveById = new Map(dedupeTracks(queue.snapshot.tracks).map((track) => [track.id, track]));
		const tracks = base.tracks.map((track) => {
			const currentEntry = liveById.get(track.id);
			return currentEntry ? mergeTrackIdentity(track, currentEntry) : track;
		});
		if (!grant) tracks[index] = withTrackStream(tracks[index]!, streamUrl);
		// A song of the same move that still loads can have learned its artist too.
		const live = queue.snapshot.transfer === base.transfer ? queue.snapshot.loading : undefined;
		const loading = base.loading?.map((entry) => live?.find(({ position }) => position === entry.position) ?? entry);
		if (!selection.commit(selectTrack({ ...base, tracks, ...(loading && { loading }) }, index), grant) || !source.isCurrent() || destroyed) return;
		const share = deferredShare?.target.trackId === target.id ? deferredShare : undefined;
		if (share) deferredShare = undefined;
		const restoreShare = share && captureShareSeek(share.intent, share.target, share.current);

		const receipt = queue.revoke(), entry = queue.entry(), { choices } = queue;
		let attachment = current;
		let version = attachmentVersion;
		const intent = playIntent;
		// Behind `gate`, the song is selected and waits for the one before it to end. An edit in that time leaves it the one to play.
		const ownsQueue = () => !destroyed && source.isCurrent() &&
			(gate ? !queue.purging && queue.choices === choices && !!queue.withEntry(entry) : queue.isCurrent(receipt));
		const isCurrent = () => ownsQueue() && current === attachment && attachmentVersion === version;
		const ownsPlay = () => isCurrent() && playIntent === intent;
		const title = Array.from(target.title.trim() || target.id).slice(0, 60).join('');
		let lead = `Selected ${title}; no stream to play.`;
		if (streamUrl) {
			const sharedPlay = pendingPlay?.result;
			await selection.flush();
			if (!ownsQueue() || attachmentVersion !== version + Number(!attachment && !!current)) return;
			attachment = current;
			version = attachmentVersion;
			restoreShare?.();
			const audio = attachment?.audio;
			lead = `Selected ${title}, paused: playback was blocked.`;
			if (sharedPlay && audio) {
				const outcome = await sharedPlay;
				if (!matchesSource(audio, streamUrl, isCurrent)) return;
				if (outcome === 'error' || audio.error) lead = `Selected ${title}; audio unavailable.`;
				else if (outcome !== 'blocked') lead = outcome && !audio.paused && !audio.ended ? `Playing ${title}.` : '';
				if (!isCurrent()) return;
				const message = [playIntent === intent && lead, suffix].filter(Boolean).join(' ');
				if (message) selection.announce(message, true);
				return;
			}
			if (!ownsPlay()) return;
			if (gate && audio && (!isNativeAudio(audio) || !await gate(audio, attachment?.channel) || !ownsPlay())) return;
			try {
				if (audio?.isConnected && audio.getAttribute('src') === streamUrl && ownsPlay()) {
					const play = audio.play;
					if (!ownsPlay()) return;
					await startElement(audio, play);
					lead = `Playing ${title}.`;
				}
			} catch {
				if (ownsPlay() && attachment) attachment.playing = false;
			}
			if (ownsPlay() && audio?.error) lead = `Selected ${title}; audio unavailable.`;
		}
		if (ownsPlay()) selection.announce(suffix ? `${lead} ${suffix}` : lead, true);
	}

	function matchesSource(audio: PlaybackElement, source: string, isCurrent: () => boolean): boolean {
		try {
			return isCurrent() && audio.isConnected && isCurrent() &&
				audio.getAttribute('src') === source && isCurrent() && audio.isConnected && isCurrent() &&
				matchesNative(audio, source);
		} catch {
			return false;
		}
	}

	function runPosition(action: () => void): void {
		nextPosition = action;
		if (positioning) return;
		positioning = true;
		try {
			while (nextPosition) {
				const run = nextPosition;
				nextPosition = undefined;
				run();
			}
		} finally {
			positioning = false;
			nextPosition = undefined;
		}
	}

	function retryShare(audio: PlaybackElement | undefined, revision: number): void {
		if (!audio || !pendingShare.current || pendingShare.revision !== revision || nextPosition) return;
		if (applyingShare?.revision === revision) {
			applyingShare.retry = true;
			return;
		}
		runPosition(() => {
			const attempt = { revision, retry: false };
			applyingShare = attempt;
			try {
				pendingShare.apply(audio, revision, () => attempt.retry);
				if (attempt.retry && !nextPosition) pendingShare.apply(audio, revision);
			} finally {
				applyingShare = undefined;
			}
		});
	}

	function captureShareSeek(intent: number, target: PositionTarget, routeIsCurrent: () => boolean) {
		if (!routeIsCurrent() || destroyed || intent !== positionIntent) return;
		const { trackId } = target;
		const track = currentTrack(queue.snapshot);
		if (track?.id !== trackId) return;
		const streamUrl = streamFor(track);
		if (!streamUrl) {
			if (selection?.prepare) deferredShare = { intent, target: { ...target }, current: routeIsCurrent };
			return;
		}
		const version = current ? attachmentVersion : attachmentVersion + 1;
		const revision = pendingShare.set({ ...target, streamUrl }, (audio) => ({
			isCurrent: () => matchesSource(audio, streamUrl, () => {
				if (!routeIsCurrent() || destroyed || current?.audio !== audio ||
					attachmentVersion !== version || positionIntent !== intent) return false;
				const selected = currentTrack(queue.snapshot);
				return selected?.id === trackId && streamFor(selected) === streamUrl;
			})
		}));
		clearJumpFeedback();
		return () => retryShare(current?.audio, revision);
	}

	function onSeekLanded(attachment: MediaAttachment, system?: SystemSeekGuard) {
		if (system || typeof attachment.soughtToEnd === 'object') return (target: number, duration: number, observed: number) => {
			attachment.soughtToEnd = system ? { end: Math.min(duration, Math.max(target, observed)), seekDuration: duration, played: attachment.audio.played } : false;
		};
	}

	function jump(direction: JumpDirection, seconds = RELATIVE_JUMP_SECONDS, system?: SystemSeekGuard): void {
		if (destroyed || queue.purging || system?.active() === false) return;
		const track = currentTrack(queue.snapshot);
		const source = streamFor(track);
		const attachment = current;
		const audio = attachment?.audio;
		const version = attachmentVersion;
		const queueRevision = queue.revision;
		const recoveringFailedSource = pendingGrant?.retry === true && get(playbackStatus) === 'error';
		const intent = recoveringFailedSource ? positionIntent : ++positionIntent;
		if (track && !recoveringFailedSource) pendingShare.supersede(track.id, source);
		const revision = pendingShare.revision;
		const isCurrent = (guard = system?.active) => !destroyed && attachmentVersion === version && queue.isCurrent(queueRevision) &&
			positionIntent === intent && pendingShare.revision === revision && guard?.() !== false;
		runPosition(() => {
			const matches = (guard = system?.active) => !!audio && !!source && matchesSource(audio, source, () => isCurrent(guard));
			const outcome = !recoveringFailedSource && attachment && audio && matches() ? jumpMedia(audio, direction, matches, () => {
				if (current === attachment) clearJumpFeedback();
			}, seconds, system?.unavailable, onSeekLanded(attachment, system)) : undefined;
			if (outcome ? !matches(system?.canReport) : !isCurrent()) return;
			if (outcome?.kind === 'jumped') lastJumpTarget = outcome.target;
			seekFeedback.update((feedback) => ({
				...feedback, jumpStatus: describeJump(direction, outcome ?? { kind: 'unavailable' }, seconds),
				jumpStatusVersion: feedback.jumpStatusVersion + 1
			}));
		});
	}

	function observeAbsoluteSeek(audio: GrantGatedTransportElement, matches: () => boolean, feedback?: string, replay = false, nativeSeeking = false, onUnavailable?: () => void): number | undefined {
		const attachment = attachmentVersion;
		const observed = readAbsoluteSeek(audio);
		if (!observed.enabled) onUnavailable?.();
		if (!matches()) return;
		const prior = get(absoluteSeek);
		const previous = prior.attachment === attachment ? prior : emptySeek;
		const observation = selection?.prepare && !observed.duration && previous.duration
			? { ...observed, duration: previous.duration, position: previous.elapsed, seeking: previous.seeking }
			: observed;
		const message = feedback ?? (nativeSeeking && observation.position !== seekAnchor ? '' : previous.feedback);
		if (feedback !== undefined || nativeSeeking || !observation.seeking) seekAnchor = observation.position;
		const elapsed = observation.seeking ? previous.elapsed : observation.position;
		if (prior.attachment !== attachment || previous.position !== observation.position ||
			previous.duration !== observation.duration || previous.enabled !== observation.enabled ||
			previous.seeking !== observation.seeking || previous.feedback !== message || (replay && message)) {
			absoluteSeek.set({ ...observation, attachment, elapsed, feedback: message,
				feedbackVersion: previous.feedbackVersion + Number(!!message && (replay || message !== previous.feedback)) });
		}
		if (observed.duration > 0 && !observed.seeking) return observed.position;
	}

	function seek(attachment: number, seconds: number, replay = true, system?: SystemSeekGuard): void {
		if (attachment !== attachmentVersion || !Number.isFinite(seconds)) return;
		const target = transportTarget();
		if (!target) return;
		const { audio, matches } = target;
		const before = positionIntent;
		const track = currentTrack(queue.snapshot);
		const sameSelection = () => currentTrack(queue.snapshot)?.id === track?.id;
		if (!track || !matches(() => positionIntent === before && sameSelection() && system?.active() !== false)) return;
		const intent = ++positionIntent;
		pendingShare.supersede(track.id, streamFor(track));
		const isCurrent = (guard = system?.active) => matches(() => positionIntent === intent && sameSelection() && guard?.() !== false);
		runPosition(() => {
			if (!isCurrent() || !current) return;
			const feedback = writeAbsoluteSeek(current.audio, seconds, isCurrent, system?.unavailable, onSeekLanded(current, system));
			const canReport = () => isCurrent(system?.canReport);
			if (canReport()) observeAbsoluteSeek(audio, canReport, feedback, replay, false, system?.unavailable);
		});
	}

	function restart(): void {
		const track = currentTrack(queue.snapshot);
		const source = streamFor(track);
		if (destroyed || !track || !source) return;
		const title = track.title?.trim() ? track.title : track.id;
		const attachment = current;
		const queueRevision = queue.revision;
		const intent = ++positionIntent;
		pendingShare.supersede(track.id, source);
		if (!attachment) return;
		const { audio } = attachment;
		const revision = pendingShare.revision;
		const isCurrent = () => queue.isCurrent(queueRevision) && current === attachment &&
			positionIntent === intent && pendingShare.revision === revision;
		const matches = () => matchesSource(audio, source, isCurrent);
		runPosition(() => {
			if (!matches()) return;

			let words = 'Could not restart';
			let available = false;
			try {
				available = restartIsAvailable(audio, matches);
				if (available && matches()) {
					const position = audio.currentTime;
					if (Number.isFinite(position) && matches()) {
						const atStart = Math.abs(position) <= 0.05;
						if (atStart) words = 'Already at the start of';
						audio.currentTime = 0;
						claimPlay();
						if (current === attachment) clearJumpFeedback();
						if (!atStart) {
							if (!matches()) return;
							const readback = audio.currentTime;
							if (Number.isFinite(readback) && Math.abs(readback) <= 0.05) words = 'Restarted';
						}
					}
				}
			} catch {}
			if (matches()) seekFeedback.update((feedback) => ({
				...feedback, restartCanSeek: available && feedback.restartCanSeek,
				restartStatus: describeRestart(words, title), restartStatusVersion: feedback.restartStatusVersion + 1
			}));
		});
	}

	async function handleEnded(
		attachment: MediaAttachment, source: string, matchesOrigin: () => boolean, listeners?: AbortSignal
	): Promise<void> {
		listeners ??= current === attachment ? current.listeners.signal : undefined;
		if (attachment.audio.ended && matchesOrigin()) {
			// A pending request for the successor can still supply this end.
			if (!pendingGrant) invalidatePlay();
			else settlePlay();
			readPlayback(attachment.audio, matchesOrigin, 'playing');
		}
		if (!selection) return;
		const { commit, flush, browseCopy, announce } = selection;
		const { audio } = attachment;
		const intent = positionIntent;
		const version = attachmentVersion;
		let generation = endGeneration;
		let revision = queue.revision;
		const ownsEnd = () => !destroyed && generation === endGeneration && intent === positionIntent &&
			queue.isCurrent(revision);
		const ownsOrigin = () => ownsEnd() && matchesOrigin() && ownsEnd();
		const base = queue.snapshot, entry = queue.entry(), { choices } = queue;
		if (!audio.ended || audio.error !== null || !attachment.playing || !ownsOrigin()) return;
		const { soughtToEnd } = attachment;
		if (typeof soughtToEnd === 'object') {
			const { duration, currentTime } = audio, { end, seekDuration, played, progressed, tailProgress, settled } = soughtToEnd, slack = SEEK_READBACK_TOLERANCE;
			const correctedTail = duration < seekDuration && settled !== undefined && (end >= seekDuration || settled >= duration - slack);
			const reachedNewEnd = correctedTail
				? currentTime >= duration - slack && (tailProgress || playedNewTail(played, audio.played, settled, duration))
				: duration > end
				? end < seekDuration || (currentTime >= duration - slack && (currentTime > end + slack || progressed || playedNewTail(played, audio.played, end, duration)))
				: duration === end && currentTime >= duration - slack && (tailProgress || (settled !== undefined && playedNewTail(played, audio.played, settled, duration)));
			if (!ownsOrigin()) return;
			if (!reachedNewEnd) { attachment.playing = attachment.soughtToEnd = false; return; }
		}
		const natural = soughtToEnd !== true;
		attachment.playing = attachment.soughtToEnd = false;
		generation = ++endGeneration;
		announce('');
		if (!ownsOrigin()) return;
		const endContext = {
			repeat: get(repeat), radioActive: false, continueRadio: false,
			sleepComplete: sleepTimer.observeEnd(natural), playing: true, validEnd: true, skip
		};
		const result = naturalEndPolicy(base, endContext);
		// Artist enrichment preserves the revision. Retry this end only while its source
		// and intent still own it, using the normal skip policy and playback grant.
		if (result.action === 'stop' && !endContext.sleepComplete && base.transfer &&
			base.tracks.some((track, i) => i > base.currentIndex && track.artistUnknown)) {
			const armed = playIntent, asked = press;
			retryArtistEnd = () => {
				if (armed !== playIntent || asked !== press || !audio.ended || version !== attachmentVersion ||
					queue.choices !== choices || queue.snapshot.transfer !== base.transfer || !ownsOrigin()) {
					retryArtistEnd = undefined;
					return;
				}
				if (!base.tracks.some((track, i) => i > base.currentIndex && track.artistUnknown && !queue.snapshot.tracks[i]?.artistUnknown)) return;
				retryArtistEnd = undefined;
				attachment.playing = attachment.soughtToEnd = true;
				void handleEnded(attachment, source, matchesOrigin, listeners);
			};
		}
		if (result.action !== 'play' || !ownsOrigin()) return;
		const track = currentTrack(result.queue);
		if (selection.prepare && track) {
			if (grantBusy()) return;
			const evidence = queue.sourceForQueuedPlay(track.id);
			if (!evidence) return;
			const index = result.queue.currentIndex;
			const failureMessage = index !== base.currentIndex
				? 'Could not start the next track. Choose a track to continue.' : undefined;
			const armed = playIntent;
			const atEnd = () => playIntent === armed && audio.ended && evidence.isCurrent() && ownsOrigin();
			const edited: Edited = () => !destroyed && !queue.purging && playIntent === armed && audio.ended && generation === endGeneration &&
				intent === positionIntent && version === attachmentVersion && queue.snapshot !== base && queue.choices === choices && !!queue.withEntry(entry) && matchesOrigin() &&
				naturalEndPolicy(queue.snapshot, { ...endContext, repeat: get(repeat) }).action === 'play' ? () => {
					// The same end once more. As a sought end, it does not count twice for the sleep timer.
					attachment.playing = attachment.soughtToEnd = true;
					return handleEnded(attachment, source, matchesOrigin, listeners);
				} : undefined;
			const stepEnd = (state: QueueState) => {
				const updated = naturalEndPolicy(state, endContext);
				return updated.action === 'play' ? updated.queue : undefined;
			};
			const handoff = async () => {
				const pending = transition.pending(track.id);
				if (pending) {
					// The early request now belongs to this end. Recheck the live queue
					// before publishing it in case the song has since become hidden.
					if (pendingGrant?.advisory) {
						pendingGrant.advisory = false;
						// An edit from before the end leaves this end valid, and the start below asks again for the queue it left.
						pendingGrant.edited = () => atEnd() ? handoff : edited();
						pendingGrant.atEnd = () => {
							const next = stepEnd(queue.snapshot);
							return atEnd() && !!next && currentTrack(next)?.id === track.id;
						};
					}
					await pending;
					if (grantBusy()) return;
					if (!atEnd()) {
						await edited()?.();
						return settleReplaced();
					}
				}
				const early = transition.claim(track.id);
				const updated = stepEnd(queue.snapshot);
				if (early && updated && currentTrack(updated)?.id === track.id) {
					return playSelected(updated, updated.currentIndex, early, '', early);
				}
				early?.protectedPlay?.close();
				if (!updated) return Promise.resolve();
				await prepareQueueStep(updated, stepEnd, {
					isCurrent: atEnd, edited,
					autoAdvance: true, failureMessage, retireSuperseded: true
				});
				return settleReplaced();
			};
			let onlineSeen = false, retryStarted = false, listenerArmed = false;
			const canRetry = () => !!failureMessage && !!listeners && !listeners.aborted && atEnd();
			const armReconnect = () => {
				if (!listeners || retryStarted || listenerArmed || globalThis.navigator?.onLine !== false || !canRetry()) return;
				cancelPendingReconnect();
				const reconnect = new AbortController();
				let unsubscribe = () => {};
				const entry = { audio, abort: () => { unsubscribe(); reconnect.abort(); } };
				const release = () => {
					unsubscribe();
					if (pendingReconnect === entry) pendingReconnect = undefined;
				};
				pendingReconnect = entry;
				unsubscribe = queue.subscribe(() => { if (!queue.isCurrent(revision)) cancelPendingReconnect(); });
				listenerArmed = true;
				onlineSeen = false;
				globalThis.addEventListener?.('online', () => {
					listenerArmed = false;
					onlineSeen = true;
					if (!grantBusy() && !retryStarted && canRetry()) {
						retryStarted = true;
						void handoff().finally(release);
					} else {
						release();
					}
				}, { once: true, signal: AbortSignal.any([listeners, reconnect.signal]) });
			};
			armReconnect();
			const inflight = !listenerArmed && failureMessage && listeners ? new AbortController() : undefined;
			if (inflight && listeners) {
				globalThis.addEventListener?.('online', () => {
					onlineSeen = true;
				}, { once: true, signal: AbortSignal.any([listeners, inflight.signal]) });
			}
			try {
				await handoff();
			} finally {
				inflight?.abort();
			}
			armReconnect();
			if (onlineSeen && !retryStarted && !grantBusy() && globalThis.navigator?.onLine !== false && canRetry()) {
				retryStarted = true;
				void handoff();
			}
			return;
		}
		const streamUrl = streamFor(track);
		const replacing = currentTrack(base)?.id !== track?.id || source !== streamUrl;
		const playbackRate = speed.observe({ audio, matches: ownsOrigin });
		if (!ownsOrigin()) return;
		if (!replacing) sound.observe();
		if (!ownsOrigin()) return;
		browseCopy.invalidate();
		if (!ownsOrigin()) return;
		pendingShare.clear();
		if (!commit(result.queue) || queue.snapshot !== result.queue || !track || !streamUrl) return;
		revision = queue.revision;
		if (attachmentVersion !== version + Number(replacing)) return;
		await flush();
		const replay = current;
		const isCurrent = () => ownsEnd() && current === replay &&
			attachmentVersion === version + (replacing ? 2 : 0);
		if (!replay || replay.playing) return;
		const target = replay.audio;
		const matches = () => matchesSource(target, streamUrl, isCurrent);
		try {
			if (!matches()) return;
			runPosition(() => { if (matches()) target.currentTime = 0; });
			if (!matches()) return;
			clearJumpFeedback();
			const play = target.play;
			if (replacing && playbackRate !== null) speed.reapply({ audio: target, matches }, playbackRate);
			if (!matches()) return;
			await play.call(target);
			// A captured play promise can fulfill before the queued pause event runs.
			if (!matches() || target.paused || target.ended || target.error !== null) return;
			replay.playing = true;
			announce(`Playing ${shortTitle(displayTitle(track))}.`, true);
		} catch {
			if (matches()) replay.playing = false;
		}
	}

	const reportCallbackError = (error: unknown): void => {
		let name = 'unknown';
		try {
			if (error instanceof Error) name = error.name;
		} catch {}
		console.error('media controller callback failed', CALLBACK_ERROR_NAMES.has(name) ? name : 'unknown');
	};

	return {
		repeat: { subscribe: repeat.subscribe },
		sound: { state: sound.state, setVolume: sound.setVolume, toggleMute: sound.toggleMute },
		observeSound: sound.observe,
		seekFeedback: { subscribe: seekFeedback.subscribe },
		absoluteSeek: { subscribe: absoluteSeek.subscribe }, seek,
		playbackStatus: { subscribe: playbackStatus.subscribe },
		get playIntent() { return playIntent; },
		get awaitingCurrentGrant() {
			return !!pendingGrant && pendingGrant.trackId === currentTrack(queue.snapshot)?.id && pendingGrant.awaited();
		},
		...controls, nextFromQueue, previousFromTransport, retryCurrent: () => startCurrent(true, false, () => take('play')),
		bindPausedTransport(track: Track) {
			const lifetime = pausedTransport = new AbortController();
			const guard = (run: () => void | Promise<void>) => () => {
				if (!lifetime.signal.aborted && !queue.purging) void Promise.resolve(run()).catch(reportCallbackError);
			};
			if (applyMediaSession({ ...track, artworkUrl: null }, { onPlay: guard(() => controls.playCurrent()),
				onNext: guard(queueTransport.onNext), onPrevious: guard(queueTransport.onPrevious) })) {
				lifetime.signal.addEventListener('abort', () => clearMediaSession(), { once: true });
			}
		},
		speed,
		clearSeekFeedback,
		restoreRepeat(storage: Pick<Storage, 'getItem'> | null): void {
			let value: string | null | undefined;
			try { value = storage?.getItem(REPEAT_KEY); } catch {}
			repeat.set(value === 'one' || value === 'queue' ? value : 'off');
		},
		setRepeat(value: string, storage: Pick<Storage, 'setItem'> | null): void {
			if (value !== 'off' && value !== 'one' && value !== 'queue') return;
			repeat.set(value);
			try { storage?.setItem(REPEAT_KEY, value); } catch {}
		},
		sleepTimer,
		/** What the member picks. Another device may be playing, and then Connect starts it here in its turn. A pick that brings
		 * other songs passes `again`, which puts them into a queue that has changed by then. */
		playSelected(base: QueueState, index: number, source: QueuedPlaySource, suffix?: string, again?: (now: QueueState) => QueueState | undefined): Promise<void> {
			void graph.wake();
			if (!base.tracks[index]) return Promise.resolve();
			const chosen = selectTrack(base, index), entry = queue.entry(chosen);
			return startPick(chosen, source, (next, evidence, edited) => playSelected(next, next.currentIndex, evidence, suffix, undefined, undefined, edited), again ?? (() => queue.withEntry(entry)), 'pick', !!again);
		},
		restart,
		jump,
		beginShareInput() { pendingShare.clear(); return ++positionIntent; },
		captureShareSeek,
		clearShareSeek,
		get pendingShareSeek() { return pendingShare.current; },
		get attachmentVersion() { return attachmentVersion; },
		get audio() { return current?.audio; },
		sharePosition: () => selectedSource() ? current?.audio.currentTime : 0,
		get attachment(): MediaAttachment | undefined { return current; },
		attach(audio: PlaybackElement): () => void {
			if (destroyed || queue.purging) return () => {};
			pausedTransport?.abort();
			if (mountedAudio.has(audio)) throw new Error('Native observations require a fresh audio element');
			mountedAudio.add(audio);
			const previous = current;
			cancelPendingReconnect(previous?.audio);
			if (previous) pendingShare.clear();
			attachmentVersion += 1;
			const receipt: NonNullable<typeof current> = { audio, playing: false, soughtToEnd: false, listeners: new AbortController() };
			current = receipt;
			previous?.listeners.abort();
			if (previous) invalidatePlay();
			const seekTarget = transportTarget();
			const trackId = currentTrack(queue.snapshot)?.id;
			const observePosition = (type?: string) => {
				if (seekTarget?.audio !== audio) return;
				const intent = positionIntent;
				const matches = () => seekTarget.matches(() => positionIntent === intent && currentTrack(queue.snapshot)?.id === trackId);
				if (!matches()) return;
				const seconds = observeAbsoluteSeek(audio, matches, undefined, false, type === 'seeking');
				if (type === 'seeking') receipt.settledSeconds = undefined;
				if (seconds !== undefined && (type === 'timeupdate' || type === 'seeked')) receipt.settledSeconds = seconds;
			};
			const capture = () => {
				if (current === receipt && !receipt.channel && isNativeAudio(audio)) receipt.channel = graph.connect(audio, { silent: transition.silentStart });
			};
			function listenForNativeEvents(): void {
				const observe = (event: Event) => {
					if (current !== receipt || event.currentTarget !== audio) return;
					const shareRevision = pendingShare.revision;
					const intent = positionIntent;
					const source = selectedSource();
					if (!source) return;
					const matches = (generation?: number) => matchesSource(audio, source, () =>
						current === receipt && selectedSource() === source && (generation === undefined || positionIntent === generation));
					if (!matches()) return;
					const marker = receipt.soughtToEnd;
					if (typeof marker === 'object' && (event.type === 'seeked' || event.type === 'timeupdate') && !audio.seeking) {
						const { currentTime, duration, paused, ended } = audio;
						if (!matches(intent)) return;
						if (event.type === 'seeked') {
							Object.assign(marker, { settled: currentTime, tailProgress: false });
							if (Number.isFinite(duration) && duration > 0 && (duration < marker.seekDuration
								? currentTime >= duration - SEEK_READBACK_TOLERANCE : marker.end < marker.seekDuration && currentTime >= duration)) marker.end = marker.seekDuration = duration;
						} else if (!paused && !ended && currentTime > (marker.settled ?? Infinity) && currentTime < duration) {
							marker.tailProgress = true;
							marker.progressed ||= currentTime > marker.end;
						}
					}
					switch (event.type) {
						case 'play':
							if (event.type === 'play' && pendingReconnect?.audio === audio) invalidatePlay();
						case 'playing':
							if (!audio.paused && !audio.ended && matches()) {
								receipt.playing = true;
								if (!pendingPlay && (event.type === 'playing' || get(playbackStatus) !== 'playing')) {
									readPlayback(audio, matches, event.type === 'playing' ? 'playing' : 'starting');
								}
							}
							return;
						case 'emptied':
							receipt.soughtToEnd = false;
							if (get(playbackStatus) === 'error') readPlayback(audio, matches, 'starting');
							return;
						case 'pause':
							if (handledPauses.has(event)) return;
							// Native completion pauses before `ended`; retain that intent.
							if (pendingReconnect?.audio === audio && !audio.ended) invalidatePlay();
							if (!audio.paused || audio.ended) return;
							break;
						case 'error':
							if (audio.error === null) return;
							break;
						case 'waiting':
							if (!audio.paused && !audio.ended && matches()) readPlayback(audio, matches, 'starting');
							return;
						case 'ratechange': return speed.observe({ audio, matches });
						case 'ended': return handleEnded(receipt, source, matches);
						case 'seeked': return;
						case 'seeking': {
							const { currentTime, duration } = audio;
							if (!matches(intent)) return;
							const hasEnd = Number.isFinite(duration) && duration > 0, slack = SEEK_READBACK_TOLERANCE;
							if (typeof marker !== 'object' || !(Math.abs(currentTime - marker.end) <= slack ||
								(marker.settled === undefined && hasEnd && duration < marker.end && Math.abs(currentTime - duration) <= slack)))
								receipt.soughtToEnd = hasEnd && currentTime >= duration;
							if (shareRevision === pendingShare.revision) pendingShare.observeSeeking(audio);
							return observeSeeking(audio, () => matches(intent));
						}
						case 'loadedmetadata':
						case 'durationchange':
							retryShare(audio, shareRevision);
							if (!matches()) return;
						default: {
							const observedIntent = positionIntent;
							const restartCanSeek = restartIsAvailable(audio, () => matches(observedIntent));
							if (!matches(observedIntent)) return;
							const feedback = get(seekFeedback);
							if (restartCanSeek !== feedback.restartCanSeek) seekFeedback.set({ ...feedback, restartCanSeek });
							return;
						}
					}
					if (!matches()) return;
					receipt.playing = false;
					endGeneration += 1;
					// A fatal decoder error may never settle the native play promise.
					if (audio.error) settlePlay('error');
					else invalidatePlay();
					readPlayback(audio, matches, get(playbackStatus));
				};
				audio.addEventListener('ratechange', (event) => {
					void Promise.resolve(observe(event)).catch(reportCallbackError);
					transition.observe('ratechange');
				}, { signal: receipt.listeners.signal });
				for (const type of ['play', 'playing', 'pause', 'error', 'ended', 'emptied', 'seeking',
					'loadedmetadata', 'durationchange', 'canplay', 'progress', 'timeupdate', 'seeked',
					...(audio.selfRendered ? ['waiting'] : [])]) {
					audio.addEventListener(type, (event) => {
						void Promise.resolve(observe(event)).catch(reportCallbackError);
						if (event.currentTarget === audio && type !== 'play' && type !== 'playing' && type !== 'pause') observePosition(type);
						if (type === 'playing' && current === receipt && isNativeAudio(audio)) releaseRetired();
						if (type === 'play' && current === receipt && !receipt.channel) void graph.wake().then(capture);
						transition.observe(type);
					}, { signal: receipt.listeners.signal });
				}
			}
			lastJumpTarget = undefined;
			listenForNativeEvents();
			speed.attach();
			const target = transportTarget();
			if (target?.attachment === receipt) {
				sound.connect(audio, target.matches, receipt.listeners.signal);
				readPlayback(audio, target.matches, 'starting');
				const attachment = attachmentVersion;
				bindSystemTransport(queue, audio, () => target.matches() ? currentTrack(queue.snapshot) : null,
					selection ? queueTransport : controls, receipt.listeners.signal, {
						audio, attachment, availability: absoluteSeek, positionIntent: () => positionIntent,
						matches: () => target.matches(() => currentTrack(queue.snapshot)?.id === trackId),
						dispatch: (action, seconds, guard) => action === 'seekto' ? seek(attachment, seconds, true, guard)
							: jump(action === 'seekforward' ? 'forward' : 'back', seconds, guard)
					});
			}
			observePosition();
			capture();
			if (isNativeAudio(audio)) transition.watch(audio, receipt.listeners.signal);
			if (previous && !transition.keeps(previous.audio)) previous.channel?.disconnect();
			keepRetired(previous?.audio);
			pause(previous?.audio);
			return () => {
				if (current === receipt) reset();
				else transition.adopt(audio);
			};
		},
		reset, purgeAtAuthBoundary,
		artistsUpdated: () => retryArtistEnd?.(),
		transition: { settle: transition.settle, get phase() { return transition.phase; } },
		/** Counts every pause, so whoever stopped playback can tell whether somebody paused it since. */
		get pauses() { return pauses; },
		get press() { return press; },
		// A queue revision would invalidate the member's outstanding selection or resume.
		get preparing() { return opening(); },
		// Between tracks of its own accord: the old one has ended and the next one's grant is on its way, or the next one
		// waits for the old one's last seconds. Paused or not, playback goes on without anyone pressing anything.
		get advancing() {
			const grant = pendingGrant;
			return grant?.autoAdvance === true && !grant.advisory && grant.intent === playIntent ||
				transition.phase === 'starting' || transition.phase === 'overlapping';
		},
		destroy() {
			destroyed = true;
			sleepTimer.cancel();
			clearShareSeek();
			reset();
			releaseRetired();
			graph.destroy();
		}
	};
}
