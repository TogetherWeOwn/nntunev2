/**
 * Where the pieces of one track start. Every piece holds the same number of bytes, so its length in time follows the
 * bitrate. The even guess is replaced by the starts that decoding shows.
 */
export class PieceMap {
	// Keep both times in milliseconds so a partial last piece cannot round an exact boundary down.
	private readonly starts: [evenMs: number, actualMs: number][];
	// A landing proves the piece covers this time, but doesn't tell us where the piece starts.
	private readonly landings = new Map<number, [firstMs: number, lastMs: number]>();

	constructor(private readonly durationMs: number, private readonly pieceMs: number) {
		this.starts = [[0, 0], [durationMs, durationMs]];
	}

	learn(piece: number, ms: number): void {
		const evenMs = piece * this.pieceMs;
		const at = this.starts.findIndex(([start]) => start >= evenMs);
		if (at < 1 || this.starts[at]![0] === evenMs) return;
		if (ms > this.starts[at - 1]![1] && ms < this.starts[at]![1]) this.starts.splice(at, 0, [evenMs, ms]);
	}

	land(piece: number, ms: number): void {
		const [first, last] = this.landings.get(piece) ?? [ms, ms];
		this.landings.set(piece, [Math.min(first, ms), Math.max(last, ms)]);
	}

	pieceAt(ms: number): number {
		for (const [piece, [first, last]] of this.landings) {
			if (first <= ms && ms <= last) return piece;
		}
		const at = this.starts.findIndex(([, start]) => start > ms);
		if (at < 1) return Math.max(0, Math.ceil(this.durationMs / this.pieceMs) - 1);
		const [[from, fromMs], [to, toMs]] = [this.starts[at - 1]!, this.starts[at]!];
		const evenMs = from + ((to - from) * (ms - fromMs)) / (toMs - fromMs);
		return Math.min(Math.ceil(to / this.pieceMs) - 1, Math.floor(evenMs / this.pieceMs));
	}

	startOf(piece: number): number {
		const evenMs = piece * this.pieceMs;
		const at = this.starts.findIndex(([start]) => start >= evenMs);
		if (at < 0) return this.durationMs;
		if (at === 0) return 0;
		const [[from, fromMs], [to, toMs]] = [this.starts[at - 1]!, this.starts[at]!];
		return fromMs + ((toMs - fromMs) * (evenMs - from)) / (to - from);
	}
}
