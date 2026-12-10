import { ApiError } from '../../api/errors.js';
import { EngineError, faultCode } from './errors.js';
import type { LinkHandlers, Scoped, WorkletLink, WorkletStatus } from './link.js';
import { PieceCache } from './pieceCache.js';
import type { EngineErrorCode, EnginePlayback, EngineState, PieceFetch } from './types.js';

/** The server cuts a track into pieces of about this much audio. */
export const PIECE_MS = 10_000;
/** Fetch the next piece once this little decoded-or-queued audio is left ahead. */
const FETCH_WHEN_AHEAD_MS = 5_000;
const NETWORK_RETRIES = 3;
const MIN_BUDGET_WAIT_S = 1;
const MAX_BUDGET_WAIT_S = 60;

type Fetched = { kind: 'piece'; bytes: ArrayBuffer } | { kind: 'missing' };

type DistributiveOmit<T, K extends PropertyKey> = T extends unknown ? Omit<T, K> : never;

const sleep = (ms: number, signal: AbortSignal) =>
	new Promise<void>((resolve, reject) => {
		if (signal.aborted) return reject(signal.reason);
		const timer = setTimeout(resolve, ms);
		signal.addEventListener(
			'abort',
			() => {
				clearTimeout(timer);
				reject(signal.reason);
			},
			{ once: true }
		);
	});

interface SeekJob {
	ms: number;
	piece: number;
	/** The id the worklet echoes once it has taken this job's seek; a status with another id is not about this job. */
	seq: number;
	done: () => void;
}

export interface PlaybackArgs {
	playId: string;
	/** The worklet session this play was opened as. */
	session: number;
	durationMs: number;
	fetchPiece: PieceFetch;
	link: WorkletLink;
	context: AudioContext;
	setVolume: (v: number) => void;
	/** Tells the owner of the context whether this play needs it to keep running. */
	idle: (resting: boolean) => void;
}

/** One track play: feeds sealed pieces to the worklet on schedule and mirrors its state. */
export class Playback extends EventTarget implements EnginePlayback {
	readonly durationMs: number;
	private readonly link: WorkletLink;
	private readonly session: number;
	private readonly handlers: LinkHandlers;
	private readonly context: AudioContext;
	private readonly fetchPiece: PieceFetch;
	private readonly setVolumeNode: (v: number) => void;
	private readonly idle: (resting: boolean) => void;
	private readonly cache = new PieceCache();
	/** Highest index a piece can have. A track whose length is a whole number of pieces may have one more, tiny. */
	private readonly lastIndex: number;
	private readonly maxIndex: number;

	private status: WorkletStatus | null = null;
	private current: EngineState = 'loading';
	private wantsPlay = false;
	private rate = 1;
	private pushed = -1;
	private inputFinished = false;
	private budgetWait = false;
	private failure: EngineErrorCode | null = null;
	private closed = false;
	private endedSent = false;
	private abort = new AbortController();
	private seekJob: SeekJob | null = null;
	private seekCalls = 0;
	private pumping = false;
	private again = false;
	private waiters = new Set<() => void>();

	constructor(args: PlaybackArgs) {
		super();
		this.durationMs = args.durationMs;
		this.link = args.link;
		this.session = args.session;
		this.context = args.context;
		this.fetchPiece = args.fetchPiece;
		this.setVolumeNode = args.setVolume;
		this.idle = args.idle;
		this.lastIndex = Math.max(0, Math.ceil(args.durationMs / PIECE_MS) - 1);
		this.maxIndex = this.lastIndex + (args.durationMs % PIECE_MS === 0 ? 1 : 0);
		this.handlers = {
			onStatus: (status) => this.onStatus(status),
			onCrash: () => this.fail('worklet_failed')
		};
		this.link.handlers = this.handlers;
	}

	get state(): EngineState {
		return this.current;
	}

	/**
	 * Hand piece 0 over and wait until its stream info is read, so a stream the engine cannot play fails here.
	 * A budget refusal on piece 0 does not hold this: the play stays in `buffering` and its fetch retries.
	 */
	async start(): Promise<void> {
		this.send({ type: 'rate', rate: this.rate });
		void this.feed(0);
		await this.until(() => this.status?.hasInfo === true || this.budgetWait);
	}

	positionMs(): number {
		const s = this.status;
		if (!s) return 0;
		let ms = s.positionMs;
		if (this.current === 'playing' && this.context.state === 'running') {
			ms += Math.max(0, this.context.currentTime - s.at) * 1000 * this.rate;
		}
		return Math.min(ms, this.durationMs);
	}

	bufferedUntilMs(): number {
		const queued = this.pushed < 0 ? 0 : (this.pushed + 1) * PIECE_MS;
		return Math.min(this.durationMs, Math.max(this.status?.decodedUntilMs ?? 0, queued));
	}

	async play(): Promise<void> {
		this.guard();
		if (this.current === 'ended') await this.seek(0);
		this.wantsPlay = true;
		this.settle();
		this.send({ type: 'play', playing: true });
		await Promise.race([
			this.context.resume(),
			new Promise<void>((resolve) => setTimeout(resolve, 500))
		]);
		if (this.context.state !== 'running') {
			this.wantsPlay = false;
			this.send({ type: 'play', playing: false });
			this.settle();
			throw new DOMException('The audio context could not start', 'NotAllowedError');
		}
		this.refresh();
		await this.until(() => this.status?.state === 'playing' || this.status?.state === 'ended');
	}

	pause(): void {
		this.wantsPlay = false;
		if (this.closed) return;
		this.send({ type: 'play', playing: false });
	}

	seek(ms: number): Promise<void> {
		this.guard();
		const target = Math.min(Math.max(0, ms), Math.max(0, this.durationMs - 1));
		this.seekJob?.done();
		// Piece 0 alone supplies the stream info a seek waits for, so its fetch outlives the seek.
		if (this.status?.hasInfo) {
			this.abort.abort();
			this.abort = new AbortController();
			this.budgetWait = false;
		}
		return new Promise<void>((resolve) => {
			const job: SeekJob = {
				ms: target,
				piece: Math.min(Math.floor(target / PIECE_MS), this.lastIndex),
				seq: ++this.seekCalls,
				done: () => {
					if (this.seekJob === job) this.seekJob = null;
					resolve();
				}
			};
			this.seekJob = job;
			this.settle();
			if (this.context.state !== 'running') void this.context.resume().catch(() => {});
			void this.restartSeek(job).catch((error) => this.crashed(error));
		});
	}

	setVolume(v: number): void {
		this.setVolumeNode(Math.min(1, Math.max(0, v)));
	}

	setRate(r: number): void {
		this.rate = Math.min(2, Math.max(0.5, r));
		this.send({ type: 'rate', rate: this.rate });
	}

	close(): void {
		if (this.closed) return;
		this.closed = true;
		this.abort.abort();
		this.seekJob?.done();
		this.cache.clear();
		if (this.link.handlers === this.handlers) this.link.handlers = null;
		this.send({ type: 'close' });
		this.current = 'idle';
		this.settle();
		this.wake();
	}

	private send(msg: DistributiveOmit<Scoped, 'session'>, transfer: Transferable[] = []): void {
		this.link.post({ ...msg, session: this.session }, transfer);
	}

	private guard(): void {
		if (this.closed) throw new EngineError('unavailable', 'playback closed');
		if (this.failure) throw new EngineError(this.failure);
	}

	/** Resolves when `ok()` holds; rejects when the play fails or closes first. */
	private until(ok: () => boolean): Promise<void> {
		return new Promise((resolve, reject) => {
			const check = () => {
				if (this.failure) {
					this.waiters.delete(check);
					reject(new EngineError(this.failure));
				} else if (this.closed) {
					this.waiters.delete(check);
					reject(new EngineError('unavailable', 'playback closed'));
				} else if (ok()) {
					this.waiters.delete(check);
					resolve();
				}
			};
			this.waiters.add(check);
			check();
		});
	}

	private wake(): void {
		for (const check of [...this.waiters]) check();
	}

	private onStatus(status: WorkletStatus): void {
		this.status = status;
		const code = faultCode(status.fault);
		if (code) return this.fail(code);
		this.refresh();
		this.wake();
		if (this.current === 'playing') {
			this.dispatchEvent(new CustomEvent('time', { detail: this.positionMs() }));
		}
		if (status.state === 'ended' && !this.endedSent) {
			this.endedSent = true;
			this.dispatchEvent(new Event('ended'));
		} else if (status.state !== 'ended') {
			this.endedSent = false;
		}
		void this.pump();
	}

	private refresh(): void {
		const next = this.derive();
		if (next !== this.current) {
			this.current = next;
			this.dispatchEvent(new CustomEvent('state', { detail: next }));
		}
		this.settle();
	}

	/** A play that is paused, ended, failed or closed needs no audio thread; the context suspends once that lasts. */
	private settle(): void {
		const seeking = this.seekJob !== null;
		this.idle(this.closed || this.current === 'error' || this.current === 'ended' || (this.current === 'paused' && !this.wantsPlay && !seeking));
	}

	private derive(): EngineState {
		if (this.closed) return 'idle';
		if (this.failure) return 'error';
		const s = this.status;
		if (this.budgetWait) return 'buffering';
		if (!s?.hasInfo || s.decodedUntilMs <= 0) return 'loading';
		if (this.seekJob) return this.wantsPlay ? 'buffering' : 'paused';
		switch (s.state) {
			case 'ended':
				return 'ended';
			case 'buffering':
				return this.wantsPlay ? 'buffering' : 'paused';
			case 'playing':
				return 'playing';
			default:
				return 'paused';
		}
	}

	private fail(code: EngineErrorCode): void {
		if (this.failure || this.closed) return;
		this.failure = code;
		this.abort.abort();
		this.seekJob?.done();
		this.refresh();
		this.dispatchEvent(new CustomEvent('error', { detail: code }));
		this.wake();
	}

	private crashed(error: unknown): void {
		if (error instanceof EngineError) this.fail(error.code);
		else if (!this.abort.signal.aborted) this.fail('unavailable');
	}

	private async restartSeek(job: SeekJob): Promise<void> {
		await this.until(() => this.status?.hasInfo === true);
		if (this.seekJob !== job) return;
		job.seq = ++this.seekCalls;
		const reply = await this.link.call({ type: 'seek', session: this.session, seq: job.seq, ms: job.ms, allowLate: job.piece === 0 });
		const code = faultCode(reply.code ?? 0);
		if (code) return this.fail(code);
		if (this.seekJob !== job) return;
		this.pushed = -1;
		this.inputFinished = false;
		this.refresh();
		await this.feed(job.piece);
	}

	/** Fetch piece `n` (or take it from the cache) and push it. A missing piece past the last one ends the input. */
	private async feed(n: number): Promise<void> {
		const signal = this.abort.signal;
		try {
			const fetched = await this.obtain(n, signal);
			if (signal.aborted || this.closed) return;
			if (fetched.kind === 'missing') {
				if (n <= this.lastIndex) return this.fail('unavailable');
				return this.finishInput();
			}
			this.pushed = n;
			this.send({ type: 'piece', n, bytes: fetched.bytes, nowS: Math.floor(Date.now() / 1000) }, [fetched.bytes]);
			if (n >= this.maxIndex) this.finishInput();
		} catch (error) {
			if (!signal.aborted) this.crashed(error);
		}
	}

	private finishInput(): void {
		this.inputFinished = true;
		this.send({ type: 'finish' });
	}

	private async obtain(n: number, signal: AbortSignal): Promise<Fetched> {
		const cached = this.cache.get(n);
		if (cached) return { kind: 'piece', bytes: cached };
		let failures = 0;
		for (;;) {
			try {
				const piece = await this.fetchPiece(n, signal);
				switch (piece.kind) {
					case 'piece':
						this.cache.put(n, piece.bytes.slice(0));
						this.setBudgetWait(false);
						return { kind: 'piece', bytes: piece.bytes };
					case 'budget': {
						this.setBudgetWait(true);
						const seconds = Math.min(MAX_BUDGET_WAIT_S, Math.max(MIN_BUDGET_WAIT_S, piece.retryAfterSeconds ?? MIN_BUDGET_WAIT_S));
						await sleep(seconds * 1000, signal);
						break;
					}
					case 'superseded':
						throw new EngineError('superseded');
					case 'not_found':
						this.setBudgetWait(false);
						return { kind: 'missing' };
				}
			} catch (error) {
				if (signal.aborted || error instanceof EngineError) throw error;
				if (error instanceof ApiError && (error.status === 401 || error.status === 403)) throw new EngineError('auth', undefined, { cause: error });
				if (++failures > NETWORK_RETRIES) throw new EngineError('unavailable', undefined, { cause: error });
				await sleep(500 * 2 ** failures, signal);
			}
		}
	}

	private setBudgetWait(on: boolean): void {
		if (this.budgetWait === on) return;
		this.budgetWait = on;
		this.refresh();
	}

	/** Decide, from the latest status, whether a piece should be fetched now. One decision at a time. */
	private async pump(): Promise<void> {
		if (this.pumping) {
			this.again = true;
			return;
		}
		this.pumping = true;
		try {
			do {
				this.again = false;
				await this.step();
			} while (this.again && !this.closed && !this.failure);
		} finally {
			this.pumping = false;
		}
	}

	private async step(): Promise<void> {
		const s = this.status;
		if (!s || this.closed || this.failure) return;
		const job = this.seekJob;
		if (job) return this.stepSeek(job, s);
		if (this.inputFinished) return;
		const next = this.pushed + 1;
		if (next === 0 || next > this.maxIndex || s.queued > 1) return;
		const ahead = this.bufferedUntilMs() - s.positionMs;
		if (ahead <= FETCH_WHEN_AHEAD_MS || (s.starved && s.queued === 0)) {
			await this.feed(next);
			this.again = true;
		}
	}

	private async stepSeek(job: SeekJob, s: WorkletStatus): Promise<void> {
		if (s.seekSeq !== job.seq) return;
		if (s.lateMs >= 0 && job.piece > 0) {
			job.piece -= 1;
			await this.restartSeek(job);
		} else if (s.seekReady) {
			job.done();
			this.refresh();
		} else if (s.starved && s.queued === 0 && this.pushed >= 0 && this.pushed < this.maxIndex) {
			await this.feed(this.pushed + 1);
			this.again = true;
		}
	}
}
