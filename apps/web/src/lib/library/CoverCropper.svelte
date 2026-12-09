<script lang="ts">
	/**
	 * Frames a picked photo as a square and hands back a 512x512 JPEG. Drag moves the photo, the
	 * slider, the wheel or +/- zoom, and the arrow keys move it when the frame has focus.
	 */
	import { onMount } from 'svelte';
	import { clampCrop, exportCover, startCrop, zoomCrop, type Crop } from './cover-crop.js';

	let { file, onuse, oncancel }: { file: File; onuse: (cover: Blob) => void; oncancel: () => void } = $props();

	const VIEW = 256;
	let url = $state('');
	let image = $state<HTMLImageElement>();
	let frame = $state<HTMLDivElement>();
	let crop = $state.raw<Crop>();
	let problem = $state('');
	let drag: { id: number; px: number; py: number; x: number; y: number } | null = null;

	$effect(() => {
		url = URL.createObjectURL(file);
		crop = undefined;
		problem = '';
		return () => URL.revokeObjectURL(url);
	});

	onMount(() => {
		const wheel = (event: WheelEvent) => {
			event.preventDefault();
			if (crop) crop = zoomCrop(crop, crop.zoom * (event.deltaY < 0 ? 1.1 : 1 / 1.1));
		};
		frame?.addEventListener('wheel', wheel, { passive: false });
		return () => frame?.removeEventListener('wheel', wheel);
	});

	const moveBy = (dx: number, dy: number) => crop && (crop = clampCrop({ ...crop, x: crop.x + dx, y: crop.y + dy }));

	function key(event: KeyboardEvent) {
		const step = event.shiftKey ? 48 : 12;
		const moves: Record<string, [number, number]> = { ArrowLeft: [step, 0], ArrowRight: [-step, 0], ArrowUp: [0, step], ArrowDown: [0, -step] };
		const move = moves[event.key];
		if (move) moveBy(...move);
		else if (crop && (event.key === '+' || event.key === '=')) crop = zoomCrop(crop, crop.zoom + 0.2);
		else if (crop && (event.key === '-' || event.key === '_')) crop = zoomCrop(crop, crop.zoom - 0.2);
		else return;
		event.preventDefault();
	}

	async function use() {
		const blob = image && crop && await exportCover(image, crop);
		if (blob) onuse(blob);
		else problem = 'We couldn’t make that photo small enough. Try another one.';
	}
</script>

<div class="cropper">
	<!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions -- a drag-and-key surface with no native control to stand in for it; the zoom slider and buttons beside it are native -->
	<div bind:this={frame} class="frame" role="group" tabindex="0" style:--view="{VIEW}px"
		aria-label="Crop area. Drag or use the arrow keys to move the photo, and plus and minus to zoom."
		onkeydown={key}
		onpointerdown={(event) => {
			if (!crop || !event.isPrimary || event.button !== 0) return;
			frame?.setPointerCapture(event.pointerId);
			drag = { id: event.pointerId, px: event.clientX, py: event.clientY, x: crop.x, y: crop.y };
		}}
		onpointermove={(event) => {
			if (drag?.id === event.pointerId && crop) crop = clampCrop({ ...crop, x: drag.x + event.clientX - drag.px, y: drag.y + event.clientY - drag.py });
		}}
		onpointerup={() => (drag = null)}
		onpointercancel={() => (drag = null)}>
		<!-- svelte-ignore a11y_missing_attribute -- the frame's label describes the photo; the image itself is only pixels -->
		<img bind:this={image} src={url} alt="" draggable="false" class:ready={!!crop}
			style:inline-size={crop && `${crop.width * (VIEW / Math.min(crop.width, crop.height)) * crop.zoom}px`}
			style:translate={crop && `${crop.x}px ${crop.y}px`}
			onload={() => (crop = startCrop(image!.naturalWidth, image!.naturalHeight, VIEW))}
			onerror={() => (problem = 'We couldn’t read that photo. Try a JPEG, PNG or WebP.')} />
	</div>
	<label class="zoom">Zoom
		<input type="range" min="1" max="4" step="0.01" value={crop?.zoom ?? 1} disabled={!crop}
			oninput={(event) => crop && (crop = zoomCrop(crop, event.currentTarget.valueAsNumber))} />
	</label>
	{#if problem}<p class="problem" role="alert">{problem}</p>{/if}
	<div class="buttons">
		<button type="button" class="nt-button nt-button--ghost" onclick={oncancel}>Back</button>
		<button type="button" class="nt-button" disabled={!crop} onclick={use}>Use photo</button>
	</div>
</div>

<style>
	.cropper { display: grid; justify-items: center; gap: var(--nt-space-px-16); }
	.frame { position: relative; inline-size: var(--view); block-size: var(--view); max-inline-size: 100%; overflow: hidden; border-radius: var(--nt-radius-sm); background: var(--nt-shell-elevated); cursor: grab; touch-action: none; user-select: none; -webkit-user-select: none; }
	.frame:active { cursor: grabbing; }
	.frame:focus-visible { outline: 2px solid var(--nt-focus-ring); outline-offset: 2px; }
	.frame img { position: absolute; inset: 0 auto auto 0; max-inline-size: none; block-size: auto; opacity: 0; pointer-events: none; }
	.frame img.ready { opacity: 1; }
	.zoom { display: grid; grid-template-columns: auto minmax(0, 1fr); align-items: center; gap: var(--nt-space-px-12); inline-size: 100%; font-size: var(--nt-text-sm); }
	.zoom input { accent-color: var(--nt-accent); }
	.problem { margin: 0; color: var(--nt-bad); font-size: var(--nt-text-sm); }
	.buttons { display: flex; justify-content: flex-end; gap: var(--nt-space-px-8); inline-size: 100%; }
	.buttons button { min-block-size: var(--nt-control); padding-inline: var(--nt-space-px-24); border-radius: var(--nt-radius-pill); cursor: pointer; font: inherit; font-weight: var(--nt-weight-strong); }
</style>
