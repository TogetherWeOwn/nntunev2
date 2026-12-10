import { EngineError } from './errors.js';

/** What the worklet reports about the open play, about every 250 ms and on any change. */
export interface WorkletStatus {
	state: 'paused' | 'playing' | 'buffering' | 'ended' | 'faulted' | 'closed';
	fault: number;
	positionMs: number;
	decodedUntilMs: number;
	hasInfo: boolean;
	/** The decoder is waiting for a piece nobody has pushed. */
	starved: boolean;
	queued: number;
	seekReady: boolean;
	/** Where a seek landed after its target, or -1. */
	lateMs: number;
	/** The worklet's `currentTime` when it reported. */
	at: number;
}

type Outgoing =
	| { type: 'begin'; seed: ArrayBuffer }
	| { type: 'open'; playId: Uint8Array; trackId: Uint8Array; serverPub: Uint8Array; durationMs: number }
	| { type: 'piece'; n: number; bytes: ArrayBuffer; nowS: number }
	| { type: 'seek'; ms: number; allowLate: boolean }
	| { type: 'finish' }
	| { type: 'play'; playing: boolean }
	| { type: 'rate'; rate: number }
	| { type: 'close' };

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

/** The page's end of the worklet's message port: request and reply calls plus the status stream. */
export class WorkletLink {
	handlers: LinkHandlers | null = null;
	private nextId = 1;
	private readonly pending = new Map<number, { resolve: (reply: Reply) => void; reject: (error: EngineError) => void }>();
	private readonly ready: Promise<number>;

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

	/** The protocol version the wasm engine speaks, once the processor is running. */
	started(timeoutMs = 5000): Promise<number> {
		let timer: ReturnType<typeof setTimeout> | undefined;
		const timeout = new Promise<number>((_, reject) => {
			timer = setTimeout(() => reject(new Error('worklet start timed out')), timeoutMs);
		});
		return Promise.race([this.ready, timeout]).finally(() => clearTimeout(timer));
	}

	post(msg: Outgoing, transfer: Transferable[] = []): void {
		this.node.port.postMessage(msg, transfer);
	}

	call(msg: Extract<Outgoing, { type: 'begin' | 'open' | 'seek' }>, transfer: Transferable[] = []): Promise<Reply> {
		const id = this.nextId++;
		return new Promise((resolve, reject) => {
			this.pending.set(id, { resolve, reject });
			this.node.port.postMessage({ ...msg, id }, transfer);
		});
	}

	private crash(): void {
		for (const call of this.pending.values()) call.reject(new EngineError('worklet_failed'));
		this.pending.clear();
		this.handlers?.onCrash();
	}
}
