import { EngineError } from './errors.js';

export interface WorkletStatus {
	state: 'paused' | 'playing' | 'buffering' | 'ended' | 'faulted' | 'closed';
	fault: number;
	positionMs: number;
	decodedUntilMs: number;
	hasInfo: boolean;
	starved: boolean;
	queued: number;
	seekReady: boolean;
	seekSeq: number;
	pieceSeq: number;
	lateMs: number;
	at: number;
}

type Outgoing =
	| { type: 'begin'; seed: ArrayBuffer }
	| { type: 'open'; session: number; playId: Uint8Array; trackId: Uint8Array; serverPub: Uint8Array; durationMs: number }
	| { type: 'piece'; session: number; n: number; bytes: ArrayBuffer; nowS: number; pieceSeq: number }
	| { type: 'piece_begin'; session: number; n: number; totalBytes: number; nowS: number }
	| { type: 'piece_chunk'; session: number; n: number; bytes: ArrayBuffer }
	| { type: 'piece_end'; session: number; n: number; pieceSeq: number }
	| { type: 'piece_abort'; session: number; n: number }
	| { type: 'seek'; session: number; seq: number; ms: number; allowLate: boolean }
	| { type: 'finish'; session: number }
	| { type: 'play'; session: number; playing: boolean }
	| { type: 'rate'; session: number; rate: number }
	| { type: 'close'; session: number };

export type Scoped = Exclude<Outgoing, { type: 'begin' | 'open' }>;

type Reply = { pub?: ArrayBuffer; code?: number };

type Incoming =
	| { type: 'ready'; protocol: number }
	| { type: 'reply'; id: number; pub?: ArrayBuffer; code?: number }
	| ({ type: 'status' } & WorkletStatus)
	| { type: 'crash'; message: string };

export interface LinkHandlers {
	onStatus(status: WorkletStatus): void;
	onCrash(): void;
}

export class WorkletLink {
	handlers: LinkHandlers | null = null;
	private nextId = 1;
	private readonly pending = new Map<number, { resolve: (reply: Reply) => void; reject: (error: EngineError) => void }>();
	private readonly ready: Promise<number>;
	private dead = false;

	constructor(private readonly node: AudioWorkletNode) {
		this.ready = new Promise((resolve, reject) => {
			const fail = () => reject(new Error('worklet failed to start'));
			node.onprocessorerror = () => {
				fail();
				this.crash();
			};
			node.port.onmessage = (event: MessageEvent<Incoming>) => {
				const msg = event.data;
				switch (msg.type) {
					case 'ready':
						resolve(msg.protocol);
						break;
					case 'reply':
						this.pending.get(msg.id)?.resolve(msg);
						this.pending.delete(msg.id);
						break;
					case 'status':
						this.handlers?.onStatus(msg);
						break;
					case 'crash':
						fail();
						this.crash();
						break;
				}
			};
		});
		this.ready.catch(() => {});
	}

	started(timeoutMs = 5000): Promise<number> {
		let timer: ReturnType<typeof setTimeout> | undefined;
		const timeout = new Promise<number>((_, reject) => {
			timer = setTimeout(() => reject(new Error('worklet start timed out')), timeoutMs);
		});
		return Promise.race([this.ready, timeout]).finally(() => clearTimeout(timer));
	}

	post(msg: Scoped, transfer: Transferable[] = []): void {
		this.node.port.postMessage(msg, transfer);
	}

	call(msg: Extract<Outgoing, { type: 'begin' | 'open' | 'seek' }>, transfer: Transferable[] = []): Promise<Reply> {
		if (this.dead) return Promise.reject(new EngineError('worklet_failed'));
		const id = this.nextId++;
		return new Promise((resolve, reject) => {
			this.pending.set(id, { resolve, reject });
			this.node.port.postMessage({ ...msg, id }, transfer);
		});
	}

	private crash(): void {
		this.dead = true;
		for (const call of this.pending.values()) call.reject(new EngineError('worklet_failed'));
		this.pending.clear();
		this.handlers?.onCrash();
	}
}
