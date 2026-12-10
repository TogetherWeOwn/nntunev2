/** The last few sealed pieces, so a short seek back costs no listening budget. */
export const CACHE_PIECES = 6;
export const CACHE_BYTES = 32 * 1024 * 1024;

export class PieceCache {
	private readonly pieces = new Map<number, ArrayBuffer>();
	private bytes = 0;

	/** Keeps `piece` itself, so pass a copy if the caller transfers the original. */
	put(n: number, piece: ArrayBuffer): void {
		this.delete(n);
		this.pieces.set(n, piece);
		this.bytes += piece.byteLength;
		for (const [oldest, old] of this.pieces) {
			if (this.pieces.size <= CACHE_PIECES && this.bytes <= CACHE_BYTES) break;
			if (oldest === n) continue;
			this.bytes -= old.byteLength;
			this.pieces.delete(oldest);
		}
	}

	/** A copy, because pushing a piece to the worklet transfers and detaches it. */
	get(n: number): ArrayBuffer | undefined {
		const piece = this.pieces.get(n);
		if (!piece) return undefined;
		this.pieces.delete(n);
		this.pieces.set(n, piece);
		return piece.slice(0);
	}

	has(n: number): boolean {
		return this.pieces.has(n);
	}

	clear(): void {
		this.pieces.clear();
		this.bytes = 0;
	}

	private delete(n: number): void {
		const old = this.pieces.get(n);
		if (old) this.bytes -= old.byteLength;
		this.pieces.delete(n);
	}
}
