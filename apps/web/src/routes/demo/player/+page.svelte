<svelte:head>
	<title>NNTune — player resilience demo</title>
	<meta name="description" content="Seek-storm and artwork-fallback demo for player smoke tests." />
</svelte:head>

<script lang="ts">
	import { onMount, tick } from 'svelte';
	import {
		applySoundPreference,
		loadSoundPreference,
		saveSoundPreference,
		type SoundPreference
	} from '#lib/player/soundPreference.js';
	import { page } from '$app/state';
	import { deriveTrackTime } from '#lib/format.js';
	import { latest } from '#lib/latest.js';
	import Artwork from '#lib/player/Artwork.svelte';
	import LevelingToggle from '#lib/player/LevelingToggle.svelte';
	import ShuffleUpcoming from '#lib/player/ShuffleUpcoming.svelte';
	import VolumeControls from '#lib/player/VolumeControls.svelte';
	import {
		applyGainToNode,
		loadLevelingEnabled,
		resolveTrackLinearGain,
		saveLevelingEnabled,
		type LevelingTags
	} from '#lib/player/replayGain.js';
	import { SeekController } from '#lib/player/seekController.js';
	import {
		applyMediaSession,
		clearMediaSession,
		setMediaSessionPosition,
		type MediaSessionSeekDetails
	} from '#lib/player/mediaSession.js';
	import { createPlayback, endedForCurrent } from '#lib/player/playback.js';
	import { createRadioOrder, parseRadioSeed } from '#lib/player/radio.js';
	import {
		clampPlaybackSpeed,
		createPlaybackSpeed,
		type PlaybackSpeed
	} from '#lib/player/playbackSpeed.js';
	import { createResumeStore, type ResumeStore } from '#lib/player/resume.js';
	import {
		createRecentlyPlayedStore,
		formatRecentPlayedAt,
		type RecentEntry,
		type RecentlyPlayedStore
	} from '#lib/player/recentlyPlayed.js';
	import { buildShareQuery, parseTimestampParam } from '#lib/player/shareTimestamp.js';
	import { createSleepTimer, type SleepTimerMode } from '#lib/player/sleepTimer.js';
	import ShortcutHelp from '#lib/player/ShortcutHelp.svelte';
	import { actionForShortcutEvent, SEEK_SECONDS } from '#lib/player/shortcuts.js';
	import {
		addTrack,
		clearQueue,
		createQueue,
		currentTrack,
		DEMO_TRACKS,
		formatQueueText,
		formatQueueM3U,
		moveToBottom,
		moveToTop,
		moveTrack,
		naturalEndPolicy,
		nextTrack,
		playNext,
		previousTrack,
		restoreQueue,
		selectTrack,
		serializeQueue,
		shuffleUpcoming,
		type QueueState,
		type RepeatMode
	} from '#lib/player/queue.js';
	import { matchesQueueQuery } from '#lib/player/queueFilter.js';
	import { createDemoTabTitle } from '#lib/player/tabTitle.js';

	const AUDIO_URL = '/api/demo/audio';
	const QUEUE_STORAGE_KEY = 'nntune:demo-queue:v1';
	const RADIO_CONTINUE_STORAGE_KEY = 'nntune:radio-continue:v1';

	const DEMO_LEVELING_TAGS: Readonly<Record<string, LevelingTags>> = {
		'demo-track': { trackGainDb: '-3.00 dB', trackPeak: 0.42 },
		'second-signal': { trackGainDb: '+4.00 dB', trackPeak: 0.3 },
		'third-light': { trackGainDb: '-1.50 dB', trackPeak: 0.48 }
	};

	type TransportState = 'selected' | 'loading' | 'playing' | 'paused' | 'error' | 'ended' | 'empty';
	let status = $state<TransportState>('selected');
	let buffering = $state(false);
	const visibleStatus = $derived(status === 'playing' && buffering ? 'buffering' : status);
	let seekReady = $state(false);
	let sourceRevision = $state(0);
	let completedSeeks = $state(0);
	let abortedSeeks = $state(0);
	let lastBytes = $state(0);

	let queue: QueueState = $state(createQueue(DEMO_TRACKS));
	let queueMoveAnnouncement = $state.raw<{ queue: QueueState; text: string } | null>(null);
	let queueAnnouncement = $derived(
		queueMoveAnnouncement?.queue === queue ? queueMoveAnnouncement.text : ''
	);
	let restored = $state(false);
	let audioEl: HTMLAudioElement | undefined = $state();
	let sound = $state.raw<SoundPreference & { restricted?: boolean }>({ volume: 1, muted: false });
	let shortcutHelp: ReturnType<typeof ShortcutHelp> | undefined;

	interface RadioState {
		order: (typeof DEMO_TRACKS)[number][];
		index: number;
		seed: number;
	}
	let radio = $state<RadioState | null>(null);
	let radioContinueEnabled = $state(true);
	let repeat = $state<RepeatMode>('off');

	const current = $derived(radio ? (radio.order[radio.index] ?? null) : currentTrack(queue));
	const inQueue = $derived(new Set(queue.tracks.map((t) => t.id)));

	let demoFilterQuery = $state('');
	let demoFilterInput: HTMLInputElement | undefined = $state();
	let visibleQueueEntries = $derived(
		queue.tracks
			.map((track, index) => ({ track, index }))
			.filter(({ track }) => matchesQueueQuery(track, demoFilterQuery))
	);

	const SHARE_COPY_DONE = 'Copied link at current time.';
	let shareCopyStatus = $state('');
	let shareCopyFallbackUrl = $state<string | null>(null);
	let shareCopyGeneration = 0;
	let shareCopyAlive = true;
	const shareCopyEnabled = $derived(
		current !== null && DEMO_TRACKS.some((track) => track.id === (current?.id ?? ''))
	);

	let queueExportStatus = $state('');
	let queueExportFallback = $state<string | null>(null);
	let queueExportGeneration = 0;
	let queueExportAlive = true;
	let queueDownloadUrl: string | null = null;

	function releaseQueueDownload(): void {
		if (queueDownloadUrl !== null) URL.revokeObjectURL(queueDownloadUrl);
		queueDownloadUrl = null;
	}

	$effect(() => {
		queue;
		queueExportGeneration += 1;
		queueExportStatus = '';
		queueExportFallback = null;
	});

	function beginQueueExport(): number {
		queueExportGeneration += 1;
		queueExportStatus = '';
		queueExportFallback = null;
		return queueExportGeneration;
	}

	async function copyQueueText(): Promise<void> {
		const generation = beginQueueExport();
		const snapshot = queue;
		if (!queueExportAlive || snapshot.tracks.length === 0) return;
		const text = formatQueueText(snapshot);
		try {
			if (typeof navigator.clipboard?.writeText !== 'function') throw new Error('No clipboard');
			await navigator.clipboard.writeText(text);
		} catch {
			if (!queueExportAlive || queue !== snapshot || generation !== queueExportGeneration) return;
			queueExportStatus = 'Clipboard unavailable. Copy the queue manually below.';
			queueExportFallback = text;
			return;
		}
		if (!queueExportAlive || queue !== snapshot || generation !== queueExportGeneration) return;
		queueExportStatus = 'Copied queue as text.';
	}

	function downloadQueueM3U(): void {
		beginQueueExport();
		if (!queueExportAlive || queue.tracks.length === 0) return;
		const link = document.createElement('a');
		try {
			// Revoking a Blob URL while the browser may still be saving it can cancel the
			// download, so keep one until the next download or teardown.
			releaseQueueDownload();
			const blob = new Blob([formatQueueM3U(queue)], { type: 'audio/x-mpegurl;charset=utf-8' });
			queueDownloadUrl = URL.createObjectURL(blob);
			link.href = queueDownloadUrl;
			link.download = 'queue.m3u';
			link.hidden = true;
			document.body.append(link);
			link.click();
			queueExportStatus = 'Download started. Check your browser’s saved downloads for queue.m3u.';
		} catch {
			releaseQueueDownload();
			queueExportStatus = 'Could not start the download. Try again or copy the queue as text.';
		} finally {
			link.remove();
		}
	}

	const playback = createPlayback({
		audio: () => audioEl,
		flush: tick,
		onPlaybackFailure: () => {
			status = 'error';
		},
		onPlaybackStarted: () => {
			status = 'playing';
		},
		onBufferingChange: (value) => {
			buffering = value;
		}
	});

	let levelingEnabled = $state(true);
	let levelingLinear = $state(1);
	let levelingCtx: AudioContext | null = null;
	let levelingSource: MediaElementAudioSourceNode | null = null;
	let levelingGain: GainNode | null = null;
	let wiredEl: HTMLAudioElement | null = null;

	function safeStorage(): Storage | null {
		try {
			return localStorage;
		} catch {
			return null;
		}
	}

	function loadRadioContinueEnabled(): boolean {
		try {
			const raw = safeStorage()?.getItem(RADIO_CONTINUE_STORAGE_KEY);
			if (raw === null || raw === undefined) return true;
			const parsed: unknown = JSON.parse(raw);
			return typeof parsed === 'boolean' ? parsed : true;
		} catch {
			return true;
		}
	}

	function setRadioContinueEnabled(enabled: boolean): void {
		radioContinueEnabled = enabled;
		try {
			safeStorage()?.setItem(RADIO_CONTINUE_STORAGE_KEY, JSON.stringify(enabled));
		} catch {}
	}

	function ensureLevelingGraph(): GainNode | null {
		try {
			if (typeof AudioContext === 'undefined' || !audioEl) return null;
			if (wiredEl !== audioEl) {
				levelingSource?.disconnect();
				levelingGain?.disconnect();
				levelingCtx ??= new AudioContext();
				levelingSource = levelingCtx.createMediaElementSource(audioEl);
				levelingGain = levelingCtx.createGain();
				levelingSource.connect(levelingGain);
				levelingGain.connect(levelingCtx.destination);
				wiredEl = audioEl;
			}
			return levelingGain;
		} catch {
			return null;
		}
	}

	function applyLeveling(): void {
		const tags = (current && DEMO_LEVELING_TAGS[current.id]) ?? {};
		const linear = resolveTrackLinearGain(tags, { enabled: levelingEnabled });
		levelingLinear = linear;
		const node = ensureLevelingGraph();
		if (node) {
			applyGainToNode(node, linear);
			resumeLevelingContext();
		}
	}

	// Autoplay policy keeps an AudioContext suspended until a user gesture, and a suspended
	// context silences routed playback, so every play path retries the resume.
	function resumeLevelingContext(): void {
		if (!levelingCtx || levelingCtx.state === 'running') return;
		void levelingCtx.resume().catch(() => {});
	}

	function setLevelingEnabled(enabled: boolean): void {
		levelingEnabled = enabled;
		saveLevelingEnabled(safeStorage(), enabled);
	}

	function playCurrent(reload = false): void {
		if (!current) return;
		resumeLevelingContext();
		if (reload || status === 'error') sourceRevision += 1;
		status = 'loading';
		void playback.play();
	}

	function pauseCurrent(): void {
		playback.pause();
		if (current && status !== 'error' && status !== 'ended') status = 'paused';
	}

	async function copyShareLink(): Promise<void> {
		const generation = (shareCopyGeneration += 1);
		shareCopyStatus = '';
		shareCopyFallbackUrl = null;
		const trackId = current?.id ?? null;
		if (trackId === null || !DEMO_TRACKS.some((track) => track.id === trackId)) return;
		const position = audioEl?.currentTime;
		if (typeof position !== 'number' || !Number.isFinite(position) || position < 0) return;
		let query: string;
		try {
			query = buildShareQuery(trackId, position);
		} catch {
			return;
		}
		const url = `${window.location.origin}/demo/player?${query}`;
		const revision = sourceRevision;
		type ClipboardWriter = { writeText: (text: string) => Promise<void> };
		let clipboard: ClipboardWriter | undefined;
		try {
			const candidate = (navigator as Navigator & { clipboard?: ClipboardWriter }).clipboard;
			clipboard = typeof candidate?.writeText === 'function' ? candidate : undefined;
		} catch {
			clipboard = undefined;
		}
		if (!clipboard) {
			shareCopyStatus = '';
			shareCopyFallbackUrl = url;
			return;
		}
		try {
			await clipboard.writeText(url);
		} catch {
			if (!shareCopyAlive || generation !== shareCopyGeneration) return;
			if (current?.id !== trackId || sourceRevision !== revision) return;
			shareCopyStatus = '';
			shareCopyFallbackUrl = url;
			return;
		}
		if (!shareCopyAlive || generation !== shareCopyGeneration) return;
		if (current?.id !== trackId || sourceRevision !== revision) return;
		shareCopyFallbackUrl = null;
		shareCopyStatus = SHARE_COPY_DONE;
	}

	let sleepMode = $state<SleepTimerMode | null>(null);
	let sleepAnnouncement = $state('Sleep timer off');
	let sleepRemainingText = $state('');
	let minutesError = $state('');
	let tracksError = $state('');
	let minutesEl: HTMLInputElement | undefined = $state();
	let tracksEl: HTMLInputElement | undefined = $state();
	let speedValue = $state('1');
	let speed: PlaybackSpeed | null = null;
	let speedFeedback = $state('');
	let speedFeedbackRate: number | null = null;
	const PRESET_SPEED_VALUES = ['0.5', '0.75', '1', '1.25', '1.5', '1.75', '2'];
	const showCustomSpeed = $derived(!PRESET_SPEED_VALUES.includes(speedValue));
	let resumeStore: ResumeStore | null = null;

	let recentStore: RecentlyPlayedStore | null = null;
	let recentEntries = $state<RecentEntry[]>([]);

	let clockOffset = 0;

	function formatSleepRemainingMs(remainingMs: number): string {
		const totalSeconds = Math.max(0, Math.ceil(Math.max(0, remainingMs) / 1000));
		const hours = Math.floor(totalSeconds / 3600);
		const minutes = Math.floor((totalSeconds % 3600) / 60);
		const seconds = totalSeconds % 60;
		if (hours > 0) {
			return `${hours}:${String(minutes).padStart(2, '0')}:${String(seconds).padStart(2, '0')}`;
		}
		return `${minutes}:${String(seconds).padStart(2, '0')}`;
	}

	function sleepProgressText(): string {
		const progress = sleepTimer.progress;
		if (progress === null) return '';
		if (progress.kind === 'duration') return formatSleepRemainingMs(progress.remainingMs);
		if (progress.kind === 'end-of-track') return 'End of track';
		const n = progress.remainingTracks;
		return `${n} track${n === 1 ? '' : 's'} remaining`;
	}

	function refreshSleepRemaining(): void {
		sleepRemainingText = sleepProgressText();
	}

	const sleepTimer = createSleepTimer({
		now: () => Date.now() + clockOffset,
		onFire: () => {
			sleepMode = null;
			sleepAnnouncement = 'Sleep timer fired — playback paused';
			sleepRemainingText = '';
			pauseCurrent();
		}
	});

	function armDuration(): void {
		const raw = minutesEl?.value.trim() ?? '';
		const minutes = Number(raw);
		const ms = minutes * 60_000;
		if (raw === '' || !Number.isFinite(minutes) || minutes <= 0 || !Number.isFinite(ms) || ms <= 0) {
			minutesError = 'Enter a positive finite number of minutes.';
			return;
		}
		try {
			sleepTimer.start({ kind: 'duration', ms });
		} catch {
			minutesError = 'Enter a positive finite number of minutes.';
			return;
		}
		minutesError = '';
		tracksError = '';
		sleepMode = sleepTimer.mode;
		sleepAnnouncement = `Sleep in ${raw} minutes`;
		refreshSleepRemaining();
	}

	function armEndOfTrack(): void {
		sleepTimer.start({ kind: 'end-of-track' });
		minutesError = '';
		tracksError = '';
		sleepMode = sleepTimer.mode;
		sleepAnnouncement = 'Sleep at end of track';
		refreshSleepRemaining();
	}

	function armStopAfter(): void {
		const raw = tracksEl?.value.trim() ?? '';
		const count = Number(raw);
		if (raw === '' || !Number.isInteger(count) || count < 1) {
			tracksError = 'Enter a whole positive integer count of tracks.';
			return;
		}
		try {
			sleepTimer.start({ kind: 'stop-after-tracks', count });
		} catch {
			tracksError = 'Enter a whole positive integer count of tracks.';
			return;
		}
		minutesError = '';
		tracksError = '';
		sleepMode = sleepTimer.mode;
		sleepAnnouncement = `Sleep after ${count} track${count === 1 ? '' : 's'}`;
		refreshSleepRemaining();
	}

	function cancelSleep(): void {
		sleepTimer.cancel();
		sleepMode = null;
		sleepAnnouncement = 'Sleep timer off';
		minutesError = '';
		tracksError = '';
		sleepRemainingText = '';
	}

	function advanceSleep(ms: number): void {
		clockOffset += ms;
		sleepTimer.tick();
		refreshSleepRemaining();
	}

	function handleSpeedChange(control: HTMLSelectElement): void {
		const value = control.value;
		if (!speed) {
			speedValue = value;
			return;
		}
		const effective = speed.set(Number(value));
		speedValue = String(effective);
		control.value = String(effective);
		if (effective !== clampPlaybackSpeed(Number(value))) {
			speedFeedback = `Speed ${value}x not applied — still ${effective}x`;
			speedFeedbackRate = effective;
		} else {
			speedFeedback = '';
			speedFeedbackRate = null;
		}
	}

	function handleNativeRateChange(event: Event): void {
		const element = event.currentTarget as HTMLAudioElement | null;
		if (!element?.isConnected) return;
		const rate = speed?.observeNativeRate(element);
		if (rate !== undefined) showVerifiedSpeed(rate);
	}

	function showVerifiedSpeed(rate: number): void {
		speedValue = String(rate);
		if (speedFeedbackRate !== null && rate !== speedFeedbackRate) {
			speedFeedback = '';
			speedFeedbackRate = null;
		}
	}

	function memoryStorage(): Pick<Storage, 'getItem' | 'setItem' | 'removeItem'> {
		const entries = new Map<string, string>();
		return {
			getItem: (key) => entries.get(key) ?? null,
			setItem: (key, value) => {
				entries.set(key, String(value));
			},
			removeItem: (key) => {
				entries.delete(key);
			}
		};
	}

	function persistPosition(
		trackId: string | undefined,
		element: HTMLAudioElement | undefined = audioEl
	): void {
		if (!trackId || !resumeStore) return;
		if (element?.ended) return;
		const position = element?.currentTime;
		if (typeof position !== 'number' || !Number.isFinite(position) || position <= 0) return;
		resumeStore.save(trackId, position);
	}

	function seekToResume(trackId: string): void {
		void tick().then(() => {
			if (current?.id !== trackId) return;
			const element = audioEl;
			if (!element || !resumeStore) return;
			const saved = resumeStore.positionFor(trackId);
			if (saved === null) return;
			try {
				element.currentTime = saved;
			} catch {}
		});
	}

	function seekCurrentResume(): void {
		if (current) seekToResume(current.id);
	}

	interface RecentRow extends RecentEntry {
		title: string;
		artist: string;
		available: boolean;
	}

	function toRecentRows(entries: RecentEntry[]): RecentRow[] {
		return entries.map((entry) => {
			const track = DEMO_TRACKS.find((candidate) => candidate.id === entry.trackId);
			return track === undefined
				? { ...entry, title: 'Unavailable track', artist: '', available: false }
				: { ...entry, title: track.title, artist: track.artist, available: true };
		});
	}

	const recentTracks = $derived(toRecentRows(recentEntries));

	function refreshRecent(): void {
		recentEntries = recentStore?.entries() ?? [];
	}

	function recordRecent(trackId: string | undefined): void {
		if (!trackId || !recentStore) return;
		recentStore.record(trackId);
		refreshRecent();
	}

	function recentLabel(playedAt: number): string {
		return formatRecentPlayedAt(playedAt, Date.now());
	}

	function clearRecent(): void {
		recentStore?.clear();
		refreshRecent();
	}

	function replayRecent(trackId: string): void {
		const deck = DEMO_TRACKS.find((track) => track.id === trackId);
		if (!deck) return;
		let index = queue.tracks.findIndex((track) => track.id === trackId);
		if (index < 0) {
			queue = addTrack(queue, deck);
			index = queue.tracks.length - 1;
		}
		selectAt(index);
	}

	// Each source gets its own element: a media event the browser queued before a src swap
	// carries nothing that says which source it was for.
	function releaseAudio(node: HTMLAudioElement, trackId: string | undefined) {
		if (restored) updateSound(sound, node, false);
		const stopObserving = playback.observe(node);
		return {
			destroy() {
				stopObserving();
				persistPosition(trackId, node);
				node.pause();
				node.removeAttribute('src');
				node.load();
			}
		};
	}

	function eventForCurrent(event: Event): boolean {
		return event.currentTarget === audioEl &&
			endedForCurrent(event.currentTarget as HTMLAudioElement, current?.streamUrl);
	}

	let timeMode = $state<'elapsed' | 'remaining'>('elapsed');
	let trackTime = $state(0);
	let trackDuration = $state(NaN);

	function timeEventForCurrent(element: HTMLAudioElement): boolean {
		if (element !== audioEl || !element.isConnected) return false;
		const expected = current?.streamUrl;
		if (!expected) return false;
		try {
			return element.currentSrc === new URL(expected, document.baseURI).href;
		} catch {
			return false;
		}
	}

	function handleTrackTime(event: Event): void {
		const target = event.currentTarget as HTMLAudioElement;
		if (!timeEventForCurrent(target)) return;
		trackTime = target.currentTime;
		trackDuration = target.duration;
	}

	$effect(() => {
		current?.streamUrl;
		sourceRevision;
		trackTime = 0;
		trackDuration = NaN;
	});

	const trackTimeSummary = $derived.by(() => {
		if (!current) return 'No track selected';
		const derived = deriveTrackTime(trackTime, trackDuration);
		const total = derived.duration === null ? '— Duration unavailable' : `of ${derived.duration}`;
		if (timeMode !== 'remaining') return `Elapsed ${derived.elapsed} ${total}`;
		if (derived.remaining === null) return `Remaining unavailable ${total}`;
		return `Remaining ${derived.remaining} ${total}`;
	});

	function handlePlay(event: Event): void {
		if (!eventForCurrent(event) || (event.currentTarget as HTMLAudioElement).paused) return;
		resumeLevelingContext();
		if (status === 'error') playCurrent(true);
		else if (status !== 'playing') {
			if (status !== 'loading') recordRecent(current?.id);
			status = 'loading';
		}
	}

	function handlePlaying(event: Event): void {
		if (!eventForCurrent(event)) return;
		resumeLevelingContext();
		if (status === 'loading' || status === 'playing') status = 'playing';
	}

	function handlePause(event: Event): void {
		// Natural completion fires pause before ended; let handleEnded advance
		// the queue instead of treating that pause as a newer user intent.
		if ((event.currentTarget as HTMLAudioElement).ended) return;
		if (eventForCurrent(event) && (status === 'loading' || status === 'playing')) pauseCurrent();
	}

	function handleError(event: Event): void {
		if (!eventForCurrent(event) || status === 'ended' || status === 'empty') return;
		playback.pause();
		status = 'error';
	}

	function goNext(): void {
		if (radio) {
			advanceRadio();
			return;
		}
		if (!current) return;
		const advanced = nextTrack(queue);
		if (advanced === queue) {
			playback.pause();
			status = 'ended';
			return;
		}
		queue = advanced;
		playCurrent();
	}

	function startRadio(): void {
		startRadioPass(parseRadioSeed(page.url.searchParams.get('radio-seed')));
	}

	function startRadioPass(seed: number): void {
		const order = createRadioOrder(DEMO_TRACKS, seed);
		if (order.length === 0) {
			playback.pause();
			status = 'ended';
			return;
		}
		radio = { order, index: 0, seed };
		playCurrent();
	}

	function advanceRadio(): void {
		if (!radio) return;
		if (radio.index < radio.order.length - 1) {
			radio = { ...radio, index: radio.index + 1 };
			playCurrent();
		} else {
			startRadioPass(radio.seed + 1);
		}
	}

	function stopRadio(): void {
		radio = null;
		playback.pause();
		status = 'ended';
	}

	function goPrevious(): void {
		const previous = previousTrack(queue);
		if (previous === queue) return;
		radio = null;
		queue = previous;
		playCurrent();
	}

	function userNext(): void {
		const outgoingId = current?.id;
		persistPosition(outgoingId);
		goNext();
		if (current?.id !== outgoingId) {
			seekCurrentResume();
			recordRecent(current?.id);
		}
	}

	function userPrevious(): void {
		const outgoingId = current?.id;
		persistPosition(outgoingId);
		goPrevious();
		if (current?.id !== outgoingId) {
			seekCurrentResume();
			recordRecent(current?.id);
		}
	}

	function clearDemoFilter(): void {
		demoFilterQuery = '';
		demoFilterInput?.focus();
	}

	function moveQueuedTrack(from: number, to: number): void {
		const moved = queue.tracks[from];
		if (!moved) return;
		const reordered =
			to === 0
				? moveToTop(queue, from)
				: to === queue.tracks.length - 1
					? moveToBottom(queue, from)
					: moveTrack(queue, from, to);
		if (reordered === queue) return;
		queue = reordered;
		queueMoveAnnouncement = {
			queue,
			text: `${moved.title} moved to ${to + 1} of ${queue.tracks.length}`
		};
	}

	function selectAt(index: number): void {
		const next = selectTrack(queue, index);
		const nextId = next.tracks[next.currentIndex]?.id;
		const shouldResume = nextId !== current?.id || !audioEl?.currentTime;
		if (nextId !== undefined && nextId !== current?.id) persistPosition(current?.id);
		radio = null;
		queue = next;
		playCurrent();
		recordRecent(nextId);
		if (nextId !== undefined && shouldResume) seekToResume(nextId);
	}

	async function playNextAt(index: number, control: HTMLButtonElement): Promise<void> {
		if (radio) return;
		const track = queue.tracks[index];
		const reordered = playNext(queue, index);
		if (reordered === queue || !track) return;
		queue = reordered;
		queueMoveAnnouncement = {
			queue,
			text: `${track.title} moved to position ${reordered.currentIndex + 2} of ${reordered.tracks.length}`
		};
		// A keyed row can move in the DOM without keeping browser focus.
		await tick();
		control.focus({ preventScroll: true });
	}

	function addToQueue(track: (typeof DEMO_TRACKS)[number]): void {
		const wasEmpty = queue.tracks.length === 0;
		queue = addTrack(queue, track);
		if (wasEmpty) {
			playCurrent();
			seekCurrentResume();
		}
	}

	function clearAll(): void {
		radio = null;
		queue = clearQueue(queue);
		status = 'empty';
		void playback.unload();
	}

	function togglePlayShortcut(): void {
		if (status === 'playing' || status === 'loading') pauseCurrent();
		else {
			const retry = status === 'error';
			playCurrent(retry);
			if (!retry) recordRecent(current?.id);
		}
	}

	function seekShortcut(deltaSeconds: number): void {
		const el = audioEl;
		if (!el) return;
		const max = Number.isFinite(el.duration) ? el.duration : Number.POSITIVE_INFINITY;
		el.currentTime = Math.min(Math.max(0, el.currentTime + deltaSeconds), max);
	}

	function updateSound(preference: SoundPreference, element = audioEl, persist = true): void {
		if (!element) return;
		const actual = applySoundPreference(element, preference);
		actual.restricted ||= sound.restricted ?? false;
		if (persist) {
			if (sound.volume !== actual.volume || sound.muted !== actual.muted) {
				saveSoundPreference(safeStorage(), actual);
			}
		}
		sound = actual;
	}

	function seekCoordinates(): { element: HTMLAudioElement } | null {
		const el = audioEl;
		if (!el || !current) return null;
		try {
			if (el.getAttribute('src') !== current.streamUrl) return null;
		} catch {
			return null;
		}
		let position = Number.NaN;
		let bound = Number.NaN;
		try {
			position = el.currentTime;
			bound = el.duration;
		} catch {}
		if (
			!Number.isFinite(position) ||
			position < 0 ||
			!Number.isFinite(bound) ||
			bound <= 0
		)
			return null;
		return { element: el };
	}

	function seekButton(deltaSeconds: number): void {
		if (!seekCoordinates()) return;
		try {
			seekShortcut(deltaSeconds);
		} catch {}
	}

	function restartCurrent(): void {
		const coords = seekCoordinates();
		if (!coords) return;
		try {
			coords.element.currentTime = 0;
		} catch {}
	}

	const GOTO_HINT_ID = 'player-goto-hint';
	const GOTO_ERROR_ID = 'player-goto-error-text';
	let gotoValue = $state('');
	let gotoError = $state('');
	let gotoStatus = $state('');

	function submitGotoTime(): void {
		gotoError = '';
		gotoStatus = '';
		const seconds = parseTimestampParam(gotoValue);
		if (
			seconds === null ||
			!Number.isFinite(seconds) ||
			seconds < 0 ||
			seconds > Number.MAX_SAFE_INTEGER
		) {
			gotoError = 'Enter a valid time in seconds, m:ss, or h:mm:ss.';
			return;
		}
		const el = audioEl;
		if (!el || !current) {
			gotoError = 'No track is selected, so there is no media to seek. Add or select a track first.';
			return;
		}
		if (!el.isConnected || !endedForCurrent(el, current.streamUrl)) {
			gotoError = 'Track media is not available right now. Wait for it to load and try again.';
			return;
		}
		let duration = Number.NaN;
		try {
			duration = el.duration;
		} catch {
			duration = Number.NaN;
		}
		if (!Number.isFinite(duration) || duration < 0) {
			gotoError = 'Duration is unavailable — the track has not loaded enough to seek yet.';
			return;
		}
		if (seconds > duration) {
			gotoError = 'That time is past the end of this track. Enter a time within the duration.';
			return;
		}
		try {
			el.currentTime = seconds;
			// Seeking to the duration can fire a native `ended`; pausing first keeps handleEnded
			// from treating it as a natural completion that advances the queue.
			if (seconds >= duration && (status === 'playing' || status === 'loading')) pauseCurrent();
		} catch {
			gotoError = 'Could not seek this track. Try again once it is playing.';
			return;
		}
		gotoStatus = `Seeked to ${seconds} seconds.`;
	}


	function handleVolumeChange(event: Event & { currentTarget: HTMLAudioElement }): void {
		if (restored && eventForCurrent(event)) updateSound(event.currentTarget);
	}

	function handleVolumeInput(volume: number): number {
		if (audioEl && restored) updateSound({ volume, muted: audioEl.muted });
		return sound.volume;
	}

	function toggleMuteShortcut(): void {
		if (!audioEl || !restored) return;
		updateSound({ volume: audioEl.volume, muted: !audioEl.muted });
	}

	function shuffleQueueUpcoming(): void {
		if (!radio) queue = shuffleUpcoming(queue);
	}

	function cycleRepeat(): void {
		if (radio) return;
		repeat = repeat === 'off' ? 'one' : repeat === 'one' ? 'queue' : 'off';
	}

	function handleGlobalKeydown(event: KeyboardEvent): void {
		const action = actionForShortcutEvent(event, document);
		if (!action) return;
		if (action === 'close-shortcuts') {
			shortcutHelp?.close();
			return;
		}
		if (shortcutHelp?.isOpen()) return;
		event.preventDefault();
		switch (action) {
			case 'toggle-play':
				togglePlayShortcut();
				break;
			case 'next-track':
				userNext();
				break;
			case 'previous-track':
				userPrevious();
				break;
			case 'seek-back':
				seekButton(-SEEK_SECONDS);
				break;
			case 'seek-forward':
				seekButton(SEEK_SECONDS);
				break;
			case 'restart-track':
				restartCurrent();
				break;
			case 'toggle-mute':
				toggleMuteShortcut();
				break;
			case 'shuffle-upcoming':
				shuffleQueueUpcoming();
				break;
			case 'cycle-repeat':
				cycleRepeat();
				break;
			case 'open-shortcuts':
				void shortcutHelp?.open();
				break;
		}
	}

	function handleEnded(event: Event): void {
		const playing = status === 'playing' || status === 'loading' ||
			(repeat === 'off' && status === 'error');
		if (!eventForCurrent(event) || !playing || !current) return;
		const endedId = current.id;
		recordRecent(endedId);
		const fired = sleepTimer.trackEnded();
		if (fired) {
			sleepRemainingText = '';
		} else {
			const progress = sleepTimer.progress;
			if (progress?.kind === 'stop-after-tracks') {
				const n = progress.remainingTracks;
				sleepAnnouncement = `Sleep after ${n} track${n === 1 ? '' : 's'}`;
			}
			refreshSleepRemaining();
		}
		resumeStore?.clear(endedId);
		const result = naturalEndPolicy(queue, {
			repeat,
			radioActive: radio !== null,
			continueRadio: radioContinueEnabled,
			playing,
			validEnd: true,
			sleepComplete: fired
		});
		if (result.action === 'stop') {
			if (!fired) {
				playback.pause();
				status = 'ended';
			}
			return;
		}
		if (result.action === 'ignore') return;
		if (result.action === 'radio') {
			if (radio) advanceRadio();
			else startRadio();
			seekCurrentResume();
			return;
		}
		queue = result.queue;
		// A fresh keyed element starts even a singleton replay at zero and
		// fences late events from the completed resource. Never use audio.loop:
		// each completion must still reach sleep timers and resume clearing.
		playCurrent(repeat !== 'off');
		if (repeat === 'off') seekCurrentResume();
	}

	$effect(() => {
		const track = current;
		const el = audioEl;
		const revision = sourceRevision;
		let active = true;
		const isCurrent = () =>
			active && current === track && audioEl === el && sourceRevision === revision &&
			!!el && endedForCurrent(el, track?.streamUrl);
		const publishPosition = () => {
			if (!isCurrent() || !el) return;
			setMediaSessionPosition({
				duration: el.duration,
				position: el.currentTime,
				playbackRate: el.playbackRate
			});
		};
		const seek = (details: MediaSessionSeekDetails, direction: -1 | 0 | 1) => {
			if (!isCurrent() || !el) return;
			const duration = el.duration;
			if (!Number.isFinite(duration) || duration <= 0) return;
			let target: number;
			if (direction === 0) {
				const time = details?.seekTime;
				if (typeof time !== 'number' || !Number.isFinite(time) || time < 0) return;
				target = time;
			} else {
				const offset = details?.seekOffset === undefined ? 10 : details.seekOffset;
				if (
					typeof offset !== 'number' || !Number.isFinite(offset) || offset <= 0 ||
					!Number.isFinite(el.currentTime)
				) return;
				target = el.currentTime + direction * offset;
			}
			try {
				el.currentTime = Math.min(duration, Math.max(0, target));
				if (target >= duration) pauseCurrent();
			} catch {
				return;
			}
			publishPosition();
		};
		applyMediaSession(track, {
			onNext: () => {
				if (isCurrent()) userNext();
			},
			onPrevious: () => {
				if (isCurrent()) userPrevious();
			},
			onPlay: () => {
				if (!isCurrent()) return;
				const retry = status === 'error';
				playCurrent(retry);
				if (!retry) recordRecent(current?.id);
			},
			onPause: () => {
				if (isCurrent()) pauseCurrent();
			},
			onSeekTo: (details) => seek(details, 0),
			onSeekForward: (details) => seek(details, 1),
			onSeekBackward: (details) => seek(details, -1)
		});
		const events = ['loadedmetadata', 'durationchange', 'timeupdate', 'seeked', 'ratechange'];
		for (const event of events) el?.addEventListener(event, publishPosition);
		publishPosition();
		return () => {
			active = false;
			for (const event of events) el?.removeEventListener(event, publishPosition);
		};
	});

	$effect(() => {
		const tabTitle = createDemoTabTitle(document);
		$effect(() => {
			tabTitle.update(current, visibleStatus === 'playing');
		});
		return () => tabTitle.restore();
	});

	$effect(() => {
		if (restored) {
			try {
				sessionStorage.setItem(QUEUE_STORAGE_KEY, serializeQueue(queue));
			} catch {}
		}
	});

	$effect(() => {
		applyLeveling();
	});

	$effect(() => {
		const sourceIdentity = `${current?.id ?? ''}:${current?.streamUrl ?? ''}:${sourceRevision}`;
		void sourceIdentity;
		shareCopyGeneration += 1;
		shareCopyStatus = '';
		shareCopyFallbackUrl = null;
	});

	$effect(() => {
		const gotoIdentity = `${current?.id ?? ''}:${current?.streamUrl ?? ''}:${sourceRevision}`;
		void gotoIdentity;
		gotoError = '';
		gotoStatus = '';
	});

	const claimStorm = latest();
	async function seekStorm(): Promise<{ completed: number; aborted: number; lastBytes: number }> {
		const isLatest = claimStorm();
		const controller = new SeekController(AUDIO_URL);
		const attempts = Array.from({ length: 10 }, (_, i) =>
			controller.seek(i * 1000, i * 1000 + 99)
		);
		await Promise.allSettled(attempts);
		const after = await controller.seek(0, 99);
		if (isLatest()) {
			seekReady = true;
			completedSeeks = controller.completed;
			abortedSeeks = controller.aborted;
			lastBytes = after.bytes.length;
		}
		return {
			completed: controller.completed,
			aborted: controller.aborted,
			lastBytes: after.bytes.length
		};
	}

	$effect(() => {
		audioEl;
		if (speed) showVerifiedSpeed(speed.apply());
	});

	onMount(() => {
		sound = loadSoundPreference(safeStorage());
		updateSound(sound, audioEl, false);
		(window as unknown as { __seekStorm?: typeof seekStorm }).__seekStorm = seekStorm;
		levelingEnabled = loadLevelingEnabled(safeStorage());
		radioContinueEnabled = loadRadioContinueEnabled();
		(
			window as unknown as {
				__levelingProbe?: () => {
					enabled: boolean;
					trackId: string | null;
					linear: number;
					contextState: AudioContextState | 'unavailable';
				};
			}
		).__levelingProbe = () => ({
			enabled: levelingEnabled,
			trackId: current?.id ?? null,
			linear: levelingLinear,
			contextState: levelingCtx?.state ?? 'unavailable'
		});
		(window as unknown as { __comforts?: { advanceSleep: typeof advanceSleep } }).__comforts = {
			advanceSleep
		};
		// Reading `localStorage` itself can throw when site storage is
		// blocked (cookie block, sandboxed iframe). Fall back to memory so
		// the rest of setup — queue restore, share links, the tick clock —
		// still runs; speed/resume then work for this page view only.
		let store: Pick<Storage, 'getItem' | 'setItem' | 'removeItem'>;
		try {
			store = localStorage;
		} catch {
			store = memoryStorage();
		}
		speed = createPlaybackSpeed({ storage: store, audio: () => audioEl });
		showVerifiedSpeed(speed.apply());
		resumeStore = createResumeStore({ storage: store });
		try {
			recentStore = createRecentlyPlayedStore({ storage: sessionStorage });
		} catch {
			recentStore = createRecentlyPlayedStore({ storage: memoryStorage() });
		}
		refreshRecent();
		try {
			queue = restoreQueue(sessionStorage.getItem(QUEUE_STORAGE_KEY), DEMO_TRACKS);
		} catch {}
		const params = new URLSearchParams(window.location.search);
		const sharedId = params.get('track');
		const shared = DEMO_TRACKS.find((track) => track.id === sharedId);
		if (shared !== undefined) {
			let index = queue.tracks.findIndex((track) => track.id === shared.id);
			if (index < 0) {
				queue = addTrack(queue, shared);
				index = queue.tracks.length - 1;
			}
			queue = selectTrack(queue, index);
			const startAt = parseTimestampParam(params.get('t')) ?? 0;
			void tick().then(() => {
				if (current?.id !== shared.id || !audioEl) return;
				try {
					audioEl.currentTime = startAt;
				} catch {}
			});
		}
		status = current ? 'selected' : 'empty';
		restored = true;
		if (shared === undefined && current) seekToResume(current.id);
		let alive = true;
		const tickId = setInterval(() => {
			if (!alive) return;
			sleepTimer.tick();
			refreshSleepRemaining();
		}, 500);
		const resyncOnVisible = () => {
			if (!alive) return;
			if (document.visibilityState !== 'visible') return;
			sleepTimer.tick();
			refreshSleepRemaining();
		};
		document.addEventListener('visibilitychange', resyncOnVisible);
		// A reload never runs the destroy path: persist the live position
		// on hide so resume survives it.
		const persistOnPageHide = () => persistPosition(current?.id);
		window.addEventListener('pagehide', persistOnPageHide);
		return () => {
			alive = false;
			sleepTimer.cancel();
			shareCopyAlive = false;
			shareCopyGeneration += 1;
			queueExportAlive = false;
			queueExportGeneration += 1;
			releaseQueueDownload();
			window.removeEventListener('pagehide', persistOnPageHide);
			document.removeEventListener('visibilitychange', resyncOnVisible);
			clearInterval(tickId);
			clearMediaSession();
			// The leveling graph is page-local: close the context so repeat
			// visits cannot exhaust the browser's context limit, and drop
			// the probe so later visits never read stale state.
			void levelingCtx?.close().catch(() => {});
			levelingCtx = null;
			levelingSource = null;
			levelingGain = null;
			wiredEl = null;
			delete (window as unknown as { __levelingProbe?: unknown }).__levelingProbe;
		};
	});
</script>

<svelte:window onkeydown={handleGlobalKeydown} />

<main class="nt-public-container nt-public-page nt-public-demo">
	<h1>Player resilience demo</h1>
	<p data-testid="player-status" role="status" aria-live="polite" aria-atomic="true">Status: {visibleStatus === 'selected' && seekReady ? 'ready' : visibleStatus}</p>

	<div data-testid="current-artwork">
		<Artwork src={current?.artworkUrl ?? null} alt={current ? `${current.title} artwork` : 'Track artwork'} />
	</div>
	<div data-testid="null-artwork">
		<Artwork src={null} alt="Demo track artwork" />
	</div>
	<div data-testid="broken-artwork">
		<Artwork src="/api/demo/missing-artwork.jpg" alt="Broken demo artwork" />
	</div>

	<div data-testid="fallback-failure-artwork">
		<Artwork
			src="/api/demo/missing-artwork.jpg"
			fallbackSrc="/api/demo/fallback-artwork.jpg"
			alt="Fallback failure artwork"
		/>
	</div>

	<p data-testid="now-playing">
		{#if current}
			{visibleStatus === 'playing' ? 'Now playing' : 'Selected'}: {current.title} — {current.artist}
		{:else}
			Queue is empty
		{/if}
	</p>

	<label>
		<input
			type="checkbox"
			checked={radioContinueEnabled}
			aria-describedby="radio-continue-scope"
			onchange={(event) => setRadioContinueEnabled(event.currentTarget.checked)}
		/>
		Continue with radio when queue ends
	</label>
	<p id="radio-continue-scope">
		Demo tracks only, not live library playback. This choice applies when the queue ends with Repeat Off;
		it does not stop a track or radio already playing.
	</p>

	{#if radio}
		<p data-testid="radio-badge" role="status">Radio</p>
		<button type="button" data-testid="radio-stop" onclick={stopRadio}>
			Stop radio
		</button>
	{/if}

	{#if status === 'error'}
		<div data-testid="player-error" role="alert">
			<p>Could not play this track. Retry playback or choose another track.</p>
			<button type="button" data-testid="player-retry" onclick={() => playCurrent(true)}>
				Retry playback
			</button>
		</div>
	{/if}

	{#key `${current?.streamUrl}:${sourceRevision}`}
		<audio
			bind:this={audioEl}
			use:releaseAudio={current?.id}
			data-testid="demo-audio"
			src={current?.streamUrl}
			preload="metadata"
			controls
			onplay={handlePlay}
			onplaying={handlePlaying}
			onpause={handlePause}
			onerror={handleError}
			onended={handleEnded}
			onvolumechange={handleVolumeChange}
			ontimeupdate={handleTrackTime}
			onloadedmetadata={handleTrackTime}
			ondurationchange={handleTrackTime}
			onratechange={handleNativeRateChange}
		></audio>
	{/key}

	<VolumeControls
		volume={sound.volume}
		muted={sound.muted}
		restricted={sound.restricted}
		ready={restored}
		onvolumeinput={handleVolumeInput}
		ontogglemute={toggleMuteShortcut}
	/>

	<div>
		<label for="track-time-mode">Time display</label>
		<select id="track-time-mode" data-testid="track-time-mode" bind:value={timeMode}>
			<option value="elapsed">Elapsed</option>
			<option value="remaining">Remaining</option>
		</select>
	</div>
	<p data-testid="track-time-summary">{trackTimeSummary}</p>

	<div>
		<button type="button" data-testid="player-prev" onclick={userPrevious} disabled={!current}>
			Previous
		</button>
		<button type="button" data-testid="player-next" onclick={userNext} disabled={!current}>
			Next
		</button>
		<label for="player-repeat">Repeat</label>
		<select
			id="player-repeat"
			data-testid="player-repeat"
			bind:value={repeat}
			disabled={radio !== null}
			aria-describedby={radio ? 'repeat-radio-explanation' : undefined}
		>
			<option value="off">Off</option>
			<option value="one">One</option>
			<option value="queue">Queue</option>
		</select>
		<p data-testid="repeat-status" role="status">Repeat: {repeat === 'one' ? 'One' : repeat === 'queue' ? 'Queue' : 'Off'}</p>
		{#if radio}
			<p id="repeat-radio-explanation">Repeat is unavailable while radio is active. Stop radio to change repeat.</p>
		{/if}
		<div>
			<button
				type="button"
				data-testid="player-seek-back"
				onclick={() => seekButton(-SEEK_SECONDS)}
				disabled={!current}
			>
				Back 10 seconds
			</button>
			<button
				type="button"
				data-testid="player-seek-forward"
				onclick={() => seekButton(SEEK_SECONDS)}
				disabled={!current}
			>
				Forward 10 seconds
			</button>
		</div>
		<div>
			<button type="button" data-testid="player-restart" onclick={restartCurrent} disabled={!current}>
				Restart track
			</button>
		</div>
		<LevelingToggle enabled={levelingEnabled} onchange={setLevelingEnabled} />
		<ShortcutHelp bind:this={shortcutHelp} />
	</div>

	<div>
		<form
			class="goto-form"
			onsubmit={(event) => {
				event.preventDefault();
				submitGotoTime();
			}}
		>
			<label for="player-goto-input">Go to time</label>
			<input
				id="player-goto-input"
				type="text"
				name="goto-time"
				autocomplete="off"
				spellcheck="false"
				data-testid="player-goto-time"
				bind:value={gotoValue}
				aria-describedby={gotoError ? `${GOTO_HINT_ID} ${GOTO_ERROR_ID}` : GOTO_HINT_ID}
				aria-invalid={gotoError ? 'true' : undefined}
			/>
			<p id={GOTO_HINT_ID}>Enter seconds, m:ss, or h:mm:ss.</p>
			<button type="submit" data-testid="player-goto-seek">Seek</button>
			{#if gotoError}
				<p data-testid="player-goto-error" id={GOTO_ERROR_ID} role="alert">{gotoError}</p>
			{/if}
			<p data-testid="player-goto-status" role="status">{gotoStatus}</p>
		</form>
	</div>

	<div>
		<button
			type="button"
			data-testid="share-copy"
			disabled={!shareCopyEnabled}
			onclick={(event) => {
				event.currentTarget.focus();
				void copyShareLink();
			}}
		>
			Copy link at current time
		</button>
		<p data-testid="share-copy-status" aria-live="polite">{shareCopyStatus}</p>
		{#if shareCopyFallbackUrl !== null}
			<div>
				<label for="share-copy-fallback-field">Share link</label>
				<input
					id="share-copy-fallback-field"
					type="text"
					readonly
					data-testid="share-copy-fallback"
					value={shareCopyFallbackUrl}
				/>
				<p data-testid="share-copy-instructions">
					Copy the link manually: focus the field and press Ctrl+C (or Cmd+C on Mac).
				</p>
			</div>
		{/if}
	</div>

	<section class="nt-public-card" data-testid="queue-panel" aria-label="Playback queue">
		<h2>Queue</h2>
		<p data-testid="queue-announcement" role="status">{queueAnnouncement}</p>
		<div class="queue-export">
			<div class="queue-export-actions">
				<button
					type="button"
					data-testid="queue-export-copy"
					disabled={queue.tracks.length === 0}
					aria-describedby="queue-export-scope queue-export-status"
					onclick={(event) => {
						event.currentTarget.focus();
						void copyQueueText();
					}}
				>
					Copy queue as text
				</button>
				<button
					type="button"
					data-testid="queue-export-download"
					disabled={queue.tracks.length === 0}
					aria-describedby="queue-export-scope queue-export-status"
					onclick={downloadQueueM3U}
				>
					Download queue.m3u
				</button>
			</div>
			<p id="queue-export-scope">Whole queue, in arranged order. Track IDs only in M3U — no audio or stream links.</p>
			<p id="queue-export-status" data-testid="queue-export-status" aria-live="polite">
				{queue.tracks.length === 0 ? 'Nothing to export: the track list is empty. Add a track first.' : queueExportStatus}
			</p>
			{#if queueExportFallback !== null}
				<label for="queue-export-fallback-field">Queue as text</label>
				<textarea
					id="queue-export-fallback-field"
					data-testid="queue-export-fallback"
					readonly
					rows="4"
					value={queueExportFallback}
					aria-describedby="queue-export-instructions"
				></textarea>
				<p id="queue-export-instructions" data-testid="queue-export-instructions">
					Copy manually: focus the field, select all (Ctrl+A or Cmd+A), then copy (Ctrl+C or Cmd+C).
					On touch screens, long-press the text, select all and choose Copy.
				</p>
			{/if}
		</div>
		<ShuffleUpcoming
			state={queue}
			radioActive={radio !== null}
			onshuffle={shuffleQueueUpcoming}
		/>
		<div class="queue-filter">
			<label for="demo-queue-filter-input">Filter queue</label>
			<input
				id="demo-queue-filter-input"
				type="search"
				bind:value={demoFilterQuery}
				bind:this={demoFilterInput}
			/>
			<button type="button" onclick={clearDemoFilter}>Clear queue filter</button>
		</div>
		<p role="status">{visibleQueueEntries.length} of {queue.tracks.length} tracks</p>
		{#if queue.tracks.length > 0 && visibleQueueEntries.length === 0}
			<p role="status">No matches in this queue</p>
		{/if}
		<ol>
			{#each visibleQueueEntries as { track, index } (track.id)}
				<li data-testid="queue-item" data-track-id={track.id}>
					<button
						type="button"
						data-testid="queue-select-{track.id}"
						aria-current={index === queue.currentIndex ? 'true' : undefined}
						onclick={() => selectAt(index)}
					>
						{track.title} — {track.artist}{index === queue.currentIndex ? (visibleStatus === 'playing' ? ' (playing)' : ' (selected)') : ''}
					</button>
					<button
						type="button"
						data-testid="queue-move-up-{track.id}"
						aria-label="Move {track.title} up"
						disabled={index === 0}
						onclick={() => moveQueuedTrack(index, index - 1)}
					>
						Up
					</button>
					<button
						type="button"
						data-testid="queue-move-down-{track.id}"
						aria-label="Move {track.title} down"
						disabled={index === queue.tracks.length - 1}
						onclick={() => moveQueuedTrack(index, index + 1)}
					>
						Down
					</button>
					<button
						type="button"
						aria-label="Move {track.title} to top"
						disabled={index === 0}
						onclick={() => moveQueuedTrack(index, 0)}
					>
						Top
					</button>
					<button
						type="button"
						aria-label="Move {track.title} to bottom"
						disabled={index === queue.tracks.length - 1}
						onclick={() => moveQueuedTrack(index, queue.tracks.length - 1)}
					>
						Bottom
					</button>
					<button
						type="button"
						class="queue-play-next"
						data-testid="queue-play-next-{track.id}"
						aria-label="Play {track.title} next"
						disabled={radio !== null}
						onclick={(event) => void playNextAt(index, event.currentTarget)}
					>
						Next
					</button>
				</li>
			{/each}
		</ol>
		<button
			type="button"
			data-testid="queue-clear"
			disabled={queue.tracks.length === 0}
			onclick={clearAll}
		>
			Clear queue
		</button>

		<h3>Add to queue</h3>
		<ul>
			{#each DEMO_TRACKS as track (track.id)}
				<li>
					<button
						type="button"
						data-testid="queue-add-{track.id}"
						disabled={inQueue.has(track.id)}
						onclick={() => addToQueue(track)}
					>
						Add {track.title}
					</button>
				</li>
			{/each}
		</ul>
	</section>

	<section class="nt-public-card" data-testid="recently-played" aria-label="Recently played">
		<h2>Recently played</h2>
		<p>
			Demo session history — synthetic demo tracks only. Clearing the queue never wipes this
			list; only Clear below does.
		</p>
		{#if recentTracks.length === 0}
			<p data-testid="recently-played-empty">
				Nothing played yet this demo session — press play to start your recent list.
			</p>
		{:else}
			<ol>
				{#each recentTracks as row (row.trackId)}
					<li class="recent-row" data-testid="recent-item" data-track-id={row.trackId}>
						{row.title}{#if row.artist} — {row.artist}{/if}
						<span data-testid="recent-played-at-{row.trackId}">{recentLabel(row.playedAt)}</span>
						{#if row.available}
							<button
								type="button"
								data-testid="recent-replay-{row.trackId}"
								onclick={() => replayRecent(row.trackId)}
							>
								Replay {row.title}
							</button>
						{/if}
					</li>
				{/each}
			</ol>
		{/if}
		<button type="button" data-testid="recently-played-clear" onclick={clearRecent}>
			Clear recently played
		</button>
	</section>

	<section class="nt-public-card" data-testid="comforts-panel" aria-label="Player comforts">
		<h2>Comforts</h2>
		<div class="sleep-row">
			<label for="sleep-minutes">Sleep timer (minutes)</label>
			<input
				id="sleep-minutes"
				type="number"
				min="1"
				value="15"
				data-testid="sleep-timer-minutes"
				bind:this={minutesEl}
				aria-invalid={minutesError ? 'true' : undefined}
				aria-describedby={minutesError ? 'sleep-minutes-error' : undefined}
				aria-errormessage={minutesError ? 'sleep-minutes-error' : undefined}
			/>
			<button type="button" data-testid="sleep-timer-set-duration" onclick={armDuration}>
				Sleep after duration
			</button>
			{#if minutesError}
				<p id="sleep-minutes-error" class="sleep-error" role="alert">{minutesError}</p>
			{/if}
		</div>
		<div>
			<button type="button" data-testid="sleep-timer-set-end-of-track" onclick={armEndOfTrack}>
				Sleep at end of track
			</button>
		</div>
		<div class="sleep-row">
			<label for="sleep-tracks">Stop after tracks</label>
			<input
				id="sleep-tracks"
				type="number"
				min="1"
				step="1"
				value="2"
				data-testid="sleep-timer-tracks"
				bind:this={tracksEl}
				aria-invalid={tracksError ? 'true' : undefined}
				aria-describedby={tracksError ? 'sleep-tracks-error' : undefined}
				aria-errormessage={tracksError ? 'sleep-tracks-error' : undefined}
			/>
			<button type="button" data-testid="sleep-timer-set-stop-after" onclick={armStopAfter}>
				Sleep after N tracks
			</button>
			{#if tracksError}
				<p id="sleep-tracks-error" class="sleep-error" role="alert">{tracksError}</p>
			{/if}
		</div>
		<div>
			<button
				type="button"
				data-testid="sleep-timer-cancel"
				disabled={sleepMode === null}
				onclick={cancelSleep}
			>
				Cancel sleep timer
			</button>
		</div>
		{#if sleepMode !== null && sleepRemainingText}
			<p data-testid="sleep-timer-remaining">{sleepRemainingText}</p>
		{/if}
		<p data-testid="sleep-timer-status" aria-live="polite">{sleepAnnouncement}</p>
		<p>Duration timers use wall-clock time and continue while paused.</p>
		<div>
			<label for="playback-speed">Playback speed</label>
			<select
				id="playback-speed"
				data-testid="playback-speed"
				value={speedValue}
				onchange={(event) => handleSpeedChange(event.currentTarget)}
			>
				{#if showCustomSpeed}
					<option value={speedValue}>{speedValue}x</option>
				{/if}
				<option value="0.5">0.5x</option>
				<option value="0.75">0.75x</option>
				<option value="1">1x</option>
				<option value="1.25">1.25x</option>
				<option value="1.5">1.5x</option>
				<option value="1.75">1.75x</option>
				<option value="2">2x</option>
			</select>
			{#if speedFeedback}
				<p data-testid="speed-status" role="status">{speedFeedback}</p>
			{/if}
		</div>
	</section>

	<button type="button" data-testid="seek-storm" onclick={() => void seekStorm()}>
		Run 10x seek storm
	</button>
	<p data-testid="seek-stats">completed {completedSeeks}, aborted {abortedSeeks}, last {lastBytes} bytes</p>
</main>

<style>
	.nt-public-demo {
		display: grid;
		grid-template-columns: repeat(auto-fit, minmax(min(100%, 8rem), 1fr));
		gap: var(--nt-space-3);
		max-inline-size: 60rem;
	}

	.nt-public-demo > :not([data-testid$='-artwork']) {
		grid-column: 1 / -1;
	}

	.nt-public-demo > [data-testid$='-artwork'] {
		display: grid;
		place-items: center;
		min-inline-size: 0;
		aspect-ratio: 1;
		overflow: hidden;
		border-radius: var(--nt-radius);
		background: var(--nt-surface-pane);
	}

	.nt-public-demo > [data-testid$='-artwork'] :global(img),
	audio {
		max-inline-size: 100%;
	}

	.nt-public-demo > p {
		margin: 0;
		color: var(--nt-fg-muted);
	}

	.queue-export {
		margin-block: var(--nt-space-3);
	}

	.queue-export-actions {
		display: flex;
		flex-wrap: wrap;
		gap: var(--nt-space-2);
	}

	.queue-export button {
		min-height: 2.75rem;
		max-width: 100%;
		padding: var(--nt-space-2) var(--nt-space-3);
		font: inherit;
	}

	.queue-export p {
		margin-block: var(--nt-space-2);
	}

	#queue-export-scope {
		color: var(--nt-fg-muted);
	}

	.queue-export textarea {
		display: block;
		width: 100%;
		min-width: 0;
		max-width: 100%;
		padding: var(--nt-space-2) var(--nt-space-3);
		font: inherit;
		color: var(--nt-fg);
		background: var(--nt-bg-raised);
		border: 1px solid var(--nt-border);
		border-radius: var(--nt-radius);
	}

	#track-time-mode:focus {
		outline: 2px solid var(--nt-accent, currentColor);
		outline-offset: 2px;
	}

	.queue-play-next {
		min-height: 2.75rem;
		min-width: 2.75rem;
		max-width: 100%;
		padding: var(--nt-space-2) var(--nt-space-3);
		font: inherit;
	}

	.queue-filter {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--nt-space-2);
	}

	.queue-filter input {
		flex: 1 1 12rem;
		min-width: 0;
		max-width: 100%;
		min-height: 2.75rem;
		padding: var(--nt-space-2) var(--nt-space-3);
		font: inherit;
		color: var(--nt-fg);
		background: var(--nt-bg-raised);
		border: 1px solid var(--nt-border);
		border-radius: var(--nt-radius);
	}

	.queue-filter input:focus-visible {
		outline: 2px solid var(--nt-accent);
		outline-offset: 2px;
	}

	.queue-filter button {
		min-height: 2.75rem;
		padding: var(--nt-space-2) var(--nt-space-3);
		font: inherit;
	}

	.sleep-row {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--nt-space-2);
	}

	.sleep-row input {
		flex: 0 1 8rem;
		min-width: 0;
		max-width: 100%;
		min-height: 2.75rem;
		padding: var(--nt-space-2) var(--nt-space-3);
		font: inherit;
		color: var(--nt-fg);
		background: var(--nt-bg-raised);
		border: 1px solid var(--nt-border);
		border-radius: var(--nt-radius);
	}

	.sleep-row button {
		min-height: 2.75rem;
		padding: var(--nt-space-2) var(--nt-space-3);
		font: inherit;
	}

	.sleep-error {
		flex-basis: 100%;
		margin: 0;
		color: var(--nt-bad);
		overflow-wrap: anywhere;
	}

	.goto-form {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--nt-space-2);
	}

	.goto-form input {
		flex: 1 1 12rem;
		min-width: 0;
		max-width: 100%;
		min-height: 2.75rem;
		padding: var(--nt-space-2) var(--nt-space-3);
		font: inherit;
		color: var(--nt-fg);
		background: var(--nt-bg-raised);
		border: 1px solid var(--nt-border);
		border-radius: var(--nt-radius);
	}

	.goto-form input:focus-visible {
		outline: 2px solid var(--nt-accent);
		outline-offset: 2px;
	}

	.goto-form button {
		min-height: 2.75rem;
		padding: var(--nt-space-2) var(--nt-space-3);
		font: inherit;
	}

	.recent-row button,
	[data-testid='recently-played-clear'] {
		min-height: 2.75rem;
		min-width: 2.75rem;
	}
</style>
