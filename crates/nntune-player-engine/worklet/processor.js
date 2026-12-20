// Appended by scripts/build_player_engine.py after the wasm-bindgen glue, which
// defines `initSync` and `Engine`. Everything the page sends arrives as bytes
// and numbers; sealed pieces and keys never leave this scope.

const STATE = ['paused', 'playing', 'buffering', 'ended', 'faulted', 'closed'];
const REPORT_SECONDS = 0.25;

class NntuneEngineProcessor extends AudioWorkletProcessor {
	constructor(options) {
		super();
		const { module, bytes } = options.processorOptions;
		initSync({ module: module ?? new WebAssembly.Module(bytes) });
		this.engine = new Engine(sampleRate);
		this.lastReportFrame = 0;
		this.lastSignature = '';
		this.session = 0;
		this.seekSeq = 0;
		this.pieceSeq = 0;
		this.scratch = new Float32Array(128);
		this.port.onmessage = (event) => {
			try {
				this.handle(event.data);
			} catch (error) {
				this.port.postMessage({ type: 'crash', message: String(error && error.message) });
			}
		};
		this.port.postMessage({ type: 'ready', protocol: Engine.protocol() });
	}

	handle(msg) {
		const engine = this.engine;
		// A play only hears messages made for its own open, so a late one from an earlier play is dropped.
		if (msg.type !== 'begin' && msg.type !== 'open' && msg.session !== this.session) return;
		switch (msg.type) {
			case 'begin': {
				const pub = engine.begin(new Uint8Array(msg.seed));
				this.port.postMessage({ type: 'reply', id: msg.id, pub: pub.buffer }, [pub.buffer]);
				return;
			}
			case 'open': {
				this.session = msg.session;
				this.seekSeq = 0;
				this.pieceSeq = 0;
				const code = engine.open(msg.playId, msg.trackId, msg.serverPub, msg.durationMs);
				this.port.postMessage({ type: 'reply', id: msg.id, code });
				break;
			}
			case 'piece':
				this.pieceSeq = msg.pieceSeq ?? this.pieceSeq;
				engine.push_piece(msg.n, new Uint8Array(msg.bytes), msg.nowS);
				engine.prime_start();
				break;
			case 'piece_begin':
				engine.begin_piece(msg.n, msg.totalBytes, msg.nowS);
				break;
			case 'piece_chunk':
				engine.push_piece_chunk(msg.n, new Uint8Array(msg.bytes));
				engine.prime_start();
				break;
			case 'piece_end':
				this.pieceSeq = msg.pieceSeq ?? this.pieceSeq;
				engine.finish_piece(msg.n);
				engine.prime_start();
				break;
			case 'piece_abort':
				engine.abort_piece(msg.n);
				break;
			case 'seek': {
				this.seekSeq = msg.seq;
				const code = engine.seek(msg.ms, msg.allowLate);
				this.port.postMessage({ type: 'reply', id: msg.id, code });
				break;
			}
			case 'finish':
				engine.finish_input();
				break;
			case 'play':
				engine.set_playing(msg.playing);
				break;
			case 'rate':
				engine.set_rate(msg.rate);
				break;
			case 'close':
				engine.close();
				break;
			default:
				return;
		}
		this.report();
	}

	report() {
		const e = this.engine;
		const status = {
			type: 'status',
			state: STATE[e.state()] ?? 'faulted',
			fault: e.fault(),
			positionMs: e.position_ms(),
			decodedUntilMs: e.decoded_until_ms(),
			hasInfo: e.has_stream_info(),
			starved: e.starved(),
			queued: e.queued_pieces(),
			seekReady: e.seek_ready(),
			seekSeq: this.seekSeq,
			pieceSeq: this.pieceSeq,
			lateMs: e.late_ms(),
			at: currentTime
		};
		this.lastReportFrame = currentFrame;
		this.lastSignature = this.signature();
		this.port.postMessage(status);
	}

	process(_inputs, outputs) {
		const output = outputs[0];
		const left = output[0];
		if (!left) return true;
		const right = output[1] ?? (this.scratch.length === left.length ? this.scratch : (this.scratch = new Float32Array(left.length)));
		this.engine.process(left, right);
		if (output.length === 1) {
			// A mono destination gets the average so nothing is lost to a dropped channel.
			for (let i = 0; i < left.length; i++) left[i] = (left[i] + right[i]) * 0.5;
		}
		if (currentFrame - this.lastReportFrame >= sampleRate * REPORT_SECONDS || this.changed()) this.report();
		return true;
	}

	signature() {
		const e = this.engine;
		return [e.state(), e.fault(), e.has_stream_info(), e.decoded_until_ms() > 0, e.starved(), e.queued_pieces(), e.seek_ready(), e.late_ms()].join();
	}

	changed() {
		return this.signature() !== this.lastSignature;
	}
}

registerProcessor('nntune-engine', NntuneEngineProcessor);
