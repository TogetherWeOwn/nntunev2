/**
 * Where the pieces of one track start. Every piece holds the same number of bytes, so its length in time follows the
 * bitrate. The even guess is replaced by the starts that decoding shows.
 */
export class PieceMap {
	private readonly starts: [piece: number, ms: number][];

	constructor(private readonly durationMs: number, pieceMs: number) {
		this.starts = [[0, 0], [durationMs / pieceMs, durationMs]];
	}

	learn(piece: number, ms: number): void {
		const at = this.starts.findIndex(([n]) => n >= piece);
		if (at < 1 || this.starts[at]![0] === piece) return;
		if (ms > this.starts[at - 1]![1] && ms < this.starts[at]![1]) this.starts.splice(at, 0, [piece, ms]);
	}

	pieceAt(ms: number): number {
		const at = this.starts.findIndex(([, start]) => start > ms);
		if (at < 1) return Math.max(0, Math.ceil(this.starts.at(-1)![0]) - 1);
		const [[from, fromMs], [to, toMs]] = [this.starts[at - 1]!, this.starts[at]!];
		return Math.min(Math.ceil(to) - 1, Math.floor(from + ((to - from) * (ms - fromMs)) / (toMs - fromMs)));
	}

	startOf(piece: number): number {
		const at = this.starts.findIndex(([n]) => n >= piece);
		if (at < 0) return this.durationMs;
		if (at === 0) return 0;
		const [[from, fromMs], [to, toMs]] = [this.starts[at - 1]!, this.starts[at]!];
		return fromMs + ((toMs - fromMs) * (piece - from)) / (to - from);
	}
}
