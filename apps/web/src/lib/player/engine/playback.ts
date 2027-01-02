import { ApiError } from '../../api/errors.js';
import { EngineError, faultCode } from './errors.js';
import type { LinkHandlers, Scoped, WorkletLink, WorkletStatus } from './link.js';
import { PieceCache } from './pieceCache.js';
import { PieceMap } from './pieceMap.js';
import type { EngineErrorCode, EnginePlayback, EngineState, PieceFetch, PieceReader } from './types.js';

export const PIECE_MS = 10_000;
// Keep the full route number through the worklet. Only the local map is zero-based.
const SHORT_BASE = 500_000;
const SHORT_MS = 2_000;
const SHORT_AHEAD_MS = 900;
const FETCH_WHEN_AHEAD_MS = 5_000;
/** Someone who stays this long after a start or jump is listening. Until then the next piece may be paid for and never heard. */
const STAYED_MS = 2_000;
/** Jumps closer together than this are one drag. Only the place where it rests is fetched. */
const DRAG_REST_MS = 200;
const NETWORK_RETRIES = 3;
const MIN_BUDGET_WAIT_S = 1;
const MAX_BUDGET_WAIT_S = 60;

type Fetched = { kind: 'piece'; bytes: ArrayBuffer; sent: boolean } | { kind: 'missing' };
type TakePart = (part: Uint8Array) => void;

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
	seq: number;
	dragged: boolean;
	done: () => void;
}

export interface PlaybackArgs {
	playId: string;
	session: number;
	durationMs: number;
	fetchPiece: PieceFetch;
	shortPieces?: boolean;
	link: WorkletLink;
	context: AudioContext;
	setVolume: (v: number) => void;
	idle: (resting: boolean) => void;
}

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
	private canShorten: boolean;
	private shortPieces = false;
	private map: PieceMap;
	private lastIndex: number;
	private maxIndex: number;

	private status: WorkletStatus | null = null;
	private current: EngineState = 'loading';
	private playRequest: symbol | null = null;
	private rate = 1;
	private pushed = -1;
	/** The worklet reports after every push. Until then its last report describes the queue before the piece. */
	private unreported = false;
	/** How long the last piece took to arrive. */
	private loadMs = 0;
	/** Where playback started or the last jump landed. */
	private landed = { ms: 0, piece: 0 };
	private flight: { n: number; reply: ReturnType<PieceFetch>; abort: AbortController; parts: Uint8Array<ArrayBuffer>[]; take: TakePart } | null = null;
	private soughtAt = -Infinity;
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
		this.canShorten = args.shortPieces === true && args.durationMs < SHORT_BASE * SHORT_MS;
		this.map = new PieceMap(args.durationMs, PIECE_MS);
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

	get playWanted(): boolean {
		return this.playRequest !== null;
	}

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
		const s = this.status;
		if (!this.seekJob && s?.state === 'buffering' && s.starved && s.queued === 0) return s.positionMs;
		const queued = this.pushed < 0 ? 0 : this.map.startOf(this.pushed + 1);
		return Math.min(this.durationMs, Math.max(s?.decodedUntilMs ?? 0, queued));
	}

	async play(): Promise<void> {
		this.guard();
		const request = Symbol();
		this.playRequest = request;
		if (this.current === 'ended') {
			await this.seek(0);
			if (this.playRequest !== request) return;
		}
		this.settle();
		this.send({ type: 'play', playing: true });
		await Promise.race([
			this.context.resume(),
			new Promise<void>((resolve) => setTimeout(resolve, 500))
		]);
		if (this.playRequest !== request) return;
		if (this.context.state !== 'running') {
			this.playRequest = null;
			this.send({ type: 'play', playing: false });
			this.settle();
			throw new DOMException('The audio context could not start', 'NotAllowedError');
		}
		this.refresh();
		await this.until(() => this.status?.state === 'playing' || this.status?.state === 'ended');
	}

	pause(): void {
		this.playRequest = null;
		if (this.closed) return;
		this.send({ type: 'play', playing: false });
		if (this.budgetWait) this.refresh();
	}

	seek(ms: number): Promise<void> {
		this.guard();
		const target = Math.min(Math.max(0, ms), Math.max(0, this.durationMs - 1));
		const piece = this.map.pieceAt(target);
		const now = performance.now();
		const dragged = now - this.soughtAt < DRAG_REST_MS;
		this.soughtAt = now;
		this.seekJob?.done();
		if (this.status?.hasInfo) this.leave(piece);
		return new Promise<void>((resolve) => {
			const job: SeekJob = {
				ms: target,
				piece,
				seq: ++this.seekCalls,
				dragged,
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
		this.dropFlight();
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
		if (status.queued > 0) this.unreported = false;
		const code = faultCode(status.fault);
		if (code) return this.fail(code);
		this.refresh();
		this.wake();
		if (this.current === 'playing') {
			this.dispatchEvent(new CustomEvent('time', { detail: this.positionMs() }));
		}
		// A jump that found no sound yet may still step back to it.
		const passedOver = this.seekJob !== null && !status.seekReady;
		if (status.state === 'ended' && !this.endedSent && !passedOver) {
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

	private settle(): void {
		const seeking = this.seekJob !== null;
		this.idle(this.closed || this.current === 'error' || this.current === 'ended' || (this.current === 'paused' && !this.playRequest && !seeking));
	}

	private derive(): EngineState {
		if (this.closed) return 'idle';
		if (this.failure) return 'error';
		const s = this.status;
		if (this.budgetWait) return !s?.hasInfo || this.playRequest ? 'buffering' : 'paused';
		if (!s?.hasInfo || s.decodedUntilMs <= 0) return 'loading';
		if (this.seekJob) return this.playRequest ? 'buffering' : 'paused';
		switch (s.state) {
			case 'ended':
				return 'ended';
			case 'buffering':
				return this.playRequest ? 'buffering' : 'paused';
			case 'playing':
				return 'playing';
			default:
				return this.playRequest ? 'buffering' : 'paused';
		}
	}

	private fail(code: EngineErrorCode): void {
		if (this.failure || this.closed) return;
		this.failure = code;
		this.abort.abort();
		this.dropFlight();
		this.seekJob?.done();
		this.refresh();
		this.dispatchEvent(new CustomEvent('error', { detail: code }));
		this.wake();
	}

	private crashed(error: unknown): void {
		if (error instanceof EngineError) this.fail(error.code);
		else if (!this.abort.signal.aborted) this.fail('unavailable');
	}

	/** Stops feeding the worklet, except that a jump into the piece already on its way can join it. */
	private leave(next: number): void {
		this.abort.abort();
		if (this.flight?.n !== next) this.dropFlight();
		this.abort = new AbortController();
		this.budgetWait = false;
	}

	private changeLayout(job: SeekJob | null, short: boolean): void {
		this.dropFlight();
		this.cache.clear();
		this.canShorten = false;
		this.shortPieces = short;
		const ms = short ? SHORT_MS : PIECE_MS;
		this.map = new PieceMap(this.durationMs, ms);
		this.lastIndex = Math.ceil(this.durationMs / ms) - 1;
		this.maxIndex = this.lastIndex + (this.durationMs % ms === 0 ? 1 : 0);
		if (job) job.piece = this.map.pieceAt(job.ms);
	}

	private async restartSeek(job: SeekJob): Promise<void> {
		await this.until(() => this.status?.hasInfo === true);
		if (this.seekJob !== job) return;
		this.leave(job.piece);
		// Keep the normal request cadence until a jump would buy a new piece.
		if (this.canShorten && !this.cache.has(job.piece) && this.flight?.n !== job.piece) {
			this.changeLayout(job, true);
		}
		job.seq = ++this.seekCalls;
		const reply = await this.link.call({ type: 'seek', session: this.session, seq: job.seq, ms: job.ms, allowLate: job.piece === 0 });
		const code = faultCode(reply.code ?? 0);
		if (code) return this.fail(code);
		if (this.seekJob !== job) return;
		this.pushed = -1;
		this.unreported = false;
		this.inputFinished = false;
		this.refresh();
		if (job.dragged && !this.cache.has(job.piece) && this.flight?.n !== job.piece) {
			await new Promise((resolve) => setTimeout(resolve, DRAG_REST_MS));
			if (this.seekJob !== job) return;
		}
		await this.feed(job.piece);
	}

	private async feed(n: number): Promise<void> {
		const signal = this.abort.signal;
		try {
			const fetched = await this.obtain(n, signal);
			if (signal.aborted || this.closed) return;
			if (fetched.kind === 'missing') {
				if (this.shortPieces && n <= this.lastIndex) {
					// Older workers only serve ten-second pieces.
					this.changeLayout(this.seekJob, false);
					if (this.seekJob) return this.restartSeek(this.seekJob);
					// Let the pump process the new seek reports after this feed returns.
					void this.seek(this.positionMs());
					return;
				}
				if (n <= this.lastIndex) return this.fail('unavailable');
				return this.finishInput();
			}
			// A status received during fetch describes the queue before this piece.
			// The worklet reports again after every push.
			this.again = false;
			this.pushed = n;
			this.sendPiece(n, fetched.bytes, !fetched.sent, true);
			this.unreported = this.status?.hasInfo === true;
			this.dispatchEvent(new Event('piece'));
			if (n >= this.maxIndex) this.finishInput();
		} catch (error) {
			if (!signal.aborted) this.crashed(error);
		}
	}

	private routeIndex(n: number): number {
		return this.shortPieces ? SHORT_BASE + n : n;
	}

	private sendPiece(n: number, bytes: ArrayBuffer, first: boolean, last: boolean): void {
		this.send({ type: 'piece', n: this.routeIndex(n), bytes, nowS: Math.floor(Date.now() / 1000), first, last }, [bytes]);
	}

	private finishInput(): void {
		this.inputFinished = true;
		this.send({ type: 'finish' });
	}

	private async obtain(n: number, signal: AbortSignal): Promise<Fetched> {
		const cached = this.cache.get(n);
		if (cached) return { kind: 'piece', bytes: cached, sent: false };
		let failures = 0;
		for (;;) {
			let sent = false;
			try {
				const piece = await this.request(n, signal, (part) => {
					this.sendPiece(n, part.slice().buffer, !sent, false);
					sent = true;
				});
				switch (piece.kind) {
					case 'piece':
						this.setBudgetWait(false);
						return { kind: 'piece', bytes: sent ? new ArrayBuffer(0) : piece.bytes.slice(0), sent };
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

	/** A jump into the piece already on its way joins that request, because the server charges for every piece it sends. */
	private request(n: number, signal: AbortSignal, send: TakePart): ReturnType<PieceFetch> {
		const take: TakePart = (part) => {
			if (!signal.aborted) send(part);
		};
		if (this.flight?.n !== n) {
			const abort = new AbortController();
			const parts: Uint8Array<ArrayBuffer>[] = [];
			const read: PieceReader = async (response) => {
				if (!this.link.pieceParts) return response.arrayBuffer();
				const body = response.body!.getReader();
				for (;;) {
					const { done, value } = await body.read();
					if (done) return new Blob(parts).arrayBuffer();
					parts.push(value);
					if (this.flight?.abort === abort) this.flight.take(value);
				}
			};
			const sentAt = performance.now();
			const reply = this.fetchPiece(this.routeIndex(n), abort.signal, read)
				.then((piece) => {
					if (piece.kind === 'piece' && !abort.signal.aborted) {
						this.cache.put(n, piece.bytes);
						this.loadMs = performance.now() - sentAt;
					}
					return piece;
				})
				.finally(() => {
					if (this.flight?.abort === abort) this.flight = null;
				});
			this.flight = { n, reply, abort, parts, take };
		} else {
			this.flight.take = take;
			this.flight.parts.forEach(take);
		}
		const { reply } = this.flight;
		return new Promise((resolve, reject) => {
			const cancel = () => reject(signal.reason);
			signal.addEventListener('abort', cancel, { once: true });
			// The signal outlives the request until the next jump, and a listener left on it would hold the piece as long.
			reply.then(resolve, reject).finally(() => signal.removeEventListener('abort', cancel));
		});
	}

	private dropFlight(): void {
		this.flight?.abort.abort();
		this.flight = null;
	}

	private setBudgetWait(on: boolean): void {
		if (this.budgetWait === on) return;
		this.budgetWait = on;
		this.refresh();
	}

	private async pump(): Promise<void> {
		if (this.pumping) {
			// It may be waiting for the end of a piece whose first part already holds the sound of a jump.
			if (this.seekJob && this.status?.seekReady && this.status.seekSeq === this.seekJob.seq) this.land(this.seekJob);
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
		if (!s?.hasInfo || this.unreported || this.closed || this.failure) return;
		if (s.starved && s.queued === 0 && this.pushed >= 0 && (!this.seekJob || s.seekReady)) this.map.learn(this.pushed + 1, s.decodedUntilMs);
		const job = this.seekJob;
		if (job) return this.stepSeek(job, s);
		if (this.inputFinished || !s.hasInfo) return;
		const next = this.pushed + 1;
		if (next === 0 || next > this.maxIndex || s.queued > 1) return;
		const ahead = this.bufferedUntilMs() - s.positionMs;
		// After a short landing piece, a cached successor may already need the full load time.
		const early = this.pushed > this.landed.piece || s.positionMs - this.landed.ms >= STAYED_MS;
		const enough = this.shortPieces && !early ? SHORT_AHEAD_MS * this.rate : FETCH_WHEN_AHEAD_MS + (early ? this.loadMs * this.rate : 0);
		if (ahead <= enough || (s.starved && s.queued === 0)) {
			await this.feed(next);
		}
	}

	private async stepSeek(job: SeekJob, s: WorkletStatus): Promise<void> {
		if (s.seekSeq !== job.seq) return;
		if (s.lateMs >= 0 && job.piece > 0) {
			// The rest of this piece is already paid for, and the jump plays into it.
			if (this.pushed < 0) return;
			this.map.learn(job.piece, s.lateMs);
			job.piece = Math.min(job.piece - 1, this.map.pieceAt(job.ms));
			job.dragged = false;
			await this.restartSeek(job);
		} else if (s.seekReady) {
			this.land(job);
		} else if (s.starved && s.queued === 0 && this.pushed >= 0 && !this.inputFinished) {
			const next = this.pushed + 1;
			// A drained piece can report the end of its discarded frames. With no frames the
			// worklet still reports the target, so continue sequentially in that case.
			if (s.decodedUntilMs < job.ms) {
				this.map.learn(next, s.decodedUntilMs);
				const guess = this.map.pieceAt(job.ms);
				if (guess > next) {
					job.piece = guess;
					job.dragged = false;
					return this.restartSeek(job);
				}
			}
			await this.feed(next);
		} else if (s.starved && s.queued === 0 && this.inputFinished) {
			// The last piece can hold only the tail of a frame that starts in the one before it.
			if (job.piece > 0 && this.pushed === job.piece) {
				job.piece--;
				job.dragged = false;
				return this.restartSeek(job);
			}
			// The audio is shorter than the track says, so nothing is left to play here.
			job.done();
			this.onStatus(s);
		}
	}

	private land(job: SeekJob): void {
		this.landed = { ms: job.ms, piece: this.flight?.n ?? (this.pushed >= 0 ? this.pushed : job.piece) };
		// A frame spanning two pieces may need both to decode again.
		if (this.landed.piece === job.piece) this.map.land(job.piece, job.ms);
		job.done();
		this.refresh();
	}
}
