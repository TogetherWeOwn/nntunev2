const SIDE = 24;

/**
 * The cover's dominant colour from RGBA pixels: the most populated 4-bit colour bucket, with
 * greys and near-blacks/whites ignored so a mostly-white sleeve still yields its accent.
 */
export function dominantColour(pixels: Uint8ClampedArray): string | null {
	const buckets = new Map<number, { count: number; r: number; g: number; b: number }>();
	for (let i = 0; i + 3 < pixels.length; i += 4) {
		const r = pixels[i]!, g = pixels[i + 1]!, b = pixels[i + 2]!;
		const max = Math.max(r, g, b), min = Math.min(r, g, b);
		if (pixels[i + 3]! < 128 || max - min < 24 || max < 40 || min > 225) continue;
		const key = (r >> 4) << 8 | (g >> 4) << 4 | (b >> 4);
		const bucket = buckets.get(key) ?? { count: 0, r: 0, g: 0, b: 0 };
		bucket.count++; bucket.r += r; bucket.g += g; bucket.b += b;
		buckets.set(key, bucket);
	}
	let best: { count: number; r: number; g: number; b: number } | undefined;
	for (const bucket of buckets.values()) if (!best || bucket.count > best.count) best = bucket;
	if (!best) return null;
	const hex = (sum: number) => Math.round(sum / best.count).toString(16).padStart(2, '0');
	return `#${hex(best.r)}${hex(best.g)}${hex(best.b)}`;
}

/**
 * Samples a cover on a canvas. Resolves null, never rejects, when the image will not load or its
 * pixels are off limits (a cross-origin cover without CORS headers taints the canvas), so callers
 * fall back to the accent tint. Same-origin covers are read as-is; cross-origin ones ask for CORS.
 */
export async function sampleCoverColour(src: string, signal?: AbortSignal): Promise<string | null> {
	try {
		const image = new Image();
		if (new URL(src, window.location.href).origin !== window.location.origin) image.crossOrigin = 'anonymous';
		image.src = src;
		await image.decode();
		if (signal?.aborted) return null;
		const canvas = document.createElement('canvas');
		canvas.width = canvas.height = SIDE;
		const context = canvas.getContext('2d', { willReadFrequently: true });
		if (!context) return null;
		context.drawImage(image, 0, 0, SIDE, SIDE);
		return dominantColour(context.getImageData(0, 0, SIDE, SIDE).data);
	} catch {
		return null;
	}
}
