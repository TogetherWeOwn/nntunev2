export const COVER_SIZE = 512;
/** The Worker takes about 100 KB; stay under it with room for the headers. */
export const MAX_COVER_BYTES = 100_000;

export interface Crop {
	/** Natural size of the picked image. */
	width: number;
	height: number;
	/** Side of the square crop window, in CSS pixels. */
	view: number;
	/** 1 fits the short side to the window; larger zooms in. */
	zoom: number;
	/** Where the image's top-left sits inside the window; zero or negative. */
	x: number;
	y: number;
}

export const MAX_ZOOM = 4;

/** CSS pixels per image pixel at this zoom. */
export const cropScale = ({ width, height, view, zoom }: Crop) => (view / Math.min(width, height)) * zoom;

/** Keeps the image covering the whole window. */
export function clampCrop(crop: Crop): Crop {
	const zoom = Math.min(MAX_ZOOM, Math.max(1, crop.zoom));
	const scale = cropScale({ ...crop, zoom });
	const min = (size: number) => Math.min(0, crop.view - size * scale);
	return {
		...crop, zoom,
		x: Math.min(0, Math.max(min(crop.width), crop.x)),
		y: Math.min(0, Math.max(min(crop.height), crop.y))
	};
}

/** Zooms about the middle of the window, so what the member framed stays framed. */
export function zoomCrop(crop: Crop, zoom: number): Crop {
	const before = cropScale(crop);
	const next = { ...crop, zoom: Math.min(MAX_ZOOM, Math.max(1, zoom)) };
	const after = cropScale(next);
	const centre = crop.view / 2;
	return clampCrop({ ...next, x: centre - ((centre - crop.x) / before) * after, y: centre - ((centre - crop.y) / before) * after });
}

export const startCrop = (width: number, height: number, view: number): Crop => {
	const crop = { width, height, view, zoom: 1, x: 0, y: 0 };
	const scale = cropScale(crop);
	return clampCrop({ ...crop, x: (view - width * scale) / 2, y: (view - height * scale) / 2 });
};

/** The square of the source image the window shows, in image pixels. */
export function cropSource(crop: Crop) {
	const scale = cropScale(crop);
	return { x: (0 - crop.x) / scale, y: (0 - crop.y) / scale, size: crop.view / scale };
}

/** Draws the framed square at 512x512 and encodes it as a JPEG under the size cap. */
export async function exportCover(image: CanvasImageSource, crop: Crop): Promise<Blob | null> {
	const canvas = document.createElement('canvas');
	canvas.width = canvas.height = COVER_SIZE;
	const context = canvas.getContext('2d');
	if (!context) return null;
	const { x, y, size } = cropSource(crop);
	// JPEG has no transparency.
	context.fillStyle = '#fff';
	context.fillRect(0, 0, COVER_SIZE, COVER_SIZE);
	context.drawImage(image, x, y, size, size, 0, 0, COVER_SIZE, COVER_SIZE);
	for (let quality = 0.9; quality >= 0.4; quality -= 0.1) {
		const blob = await new Promise<Blob | null>((resolve) => canvas.toBlob(resolve, 'image/jpeg', quality));
		if (blob && blob.size <= MAX_COVER_BYTES) return blob;
	}
	return null;
}
