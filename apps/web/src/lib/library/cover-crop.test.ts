import { expect, it } from 'vitest';
import { clampCrop, cropScale, cropSource, startCrop, zoomCrop } from './cover-crop.js';

it('starts with the middle of the photo framed and never lets the window show past its edge', () => {
	const crop = startCrop(1000, 500, 250);
	expect(cropSource(crop)).toEqual({ x: 250, y: 0, size: 500 });
	expect(clampCrop({ ...crop, x: 100, y: 100 })).toMatchObject({ x: 0, y: 0 });
	const far = clampCrop({ ...crop, x: -5000, y: -5000 });
	expect(far.x).toBe(250 - 1000 * cropScale(crop));
	expect(far.y).toBe(0);
});

it('zooms about the middle of the window', () => {
	const crop = startCrop(800, 800, 200);
	const before = cropSource(crop);
	const zoomed = zoomCrop(crop, 2);
	const after = cropSource(zoomed);
	expect(after.size).toBe(before.size / 2);
	expect(after.x + after.size / 2).toBeCloseTo(before.x + before.size / 2);
	expect(zoomCrop(crop, 99).zoom).toBe(4);
	expect(zoomCrop(crop, 0.1).zoom).toBe(1);
});
