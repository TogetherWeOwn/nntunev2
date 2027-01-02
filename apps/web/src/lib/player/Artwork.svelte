<script lang="ts">
	import {
		ARTWORK_FALLBACK_ALT,
		ARTWORK_PLACEHOLDER_SRC,
		nextArtworkSrcAfterError,
		resetFailedArtworkSrcOnChange,
		resolveArtwork
	} from './artwork.js';
	import { artSrcset } from '../library/art.js';

	interface Props {
		src?: string | null;
		alt?: string;
		fallbackSrc?: string;
		class?: string;
		sizes?: string;
		color?: string | null;
		eager?: boolean;
		onload?: (event: Event) => void;
	}

	let {
		src = null,
		alt,
		fallbackSrc = ARTWORK_PLACEHOLDER_SRC,
		class: className = '',
		sizes,
		color = null,
		eager = false,
		onload
	}: Props = $props();

	let resolved = $derived(resolveArtwork(src, { fallbackSrc, alt }));
	let failedSrc = $state<string | null>(null);
	let fallbackFailed = $state(false);
	let lastResolvedSrc = $state<string | null>(null);
	let shownSrc = $derived(failedSrc === resolved.src ? fallbackSrc : resolved.src);
	let isFallback = $derived(shownSrc === fallbackSrc);
	let shownAlt = $derived(isFallback && resolved.alt === '' ? ARTWORK_FALLBACK_ALT : resolved.alt);
	let srcset = $derived(sizes && !isFallback ? artSrcset(shownSrc) : undefined);
	let tinted = $derived(color !== null && !isFallback);
	let loadedSrc = $state<string | null>(null);

	// An image cached or finished before hydration never fires `load` for us.
	function markIfComplete(img: HTMLImageElement): void {
		if (img.complete && img.naturalWidth > 0) loadedSrc = shownSrc;
	}

	$effect(() => {
		const currentSrc = resolved.src;
		if (lastResolvedSrc !== null && lastResolvedSrc !== currentSrc) {
			failedSrc = resetFailedArtworkSrcOnChange(lastResolvedSrc, currentSrc, failedSrc);
			fallbackFailed = false;
		}
		lastResolvedSrc = currentSrc;
	});

	function handleError(): void {
		if (nextArtworkSrcAfterError(shownSrc, fallbackSrc) === null) {
			fallbackFailed = true;
			return;
		}
		failedSrc = resolved.src;
	}
</script>

{#if fallbackFailed}
	<span class={className} role="img" aria-label={shownAlt} data-testid="track-artwork-fallback">
		{shownAlt}
	</span>
{:else}
	<img
		src={shownSrc}
		{srcset}
		sizes={srcset ? sizes : undefined}
		alt={shownAlt}
		class={[className, loadedSrc === shownSrc && 'loaded', tinted && 'tinted']}
		style:background-color={tinted ? color : undefined}
		loading={eager ? 'eager' : 'lazy'}
		fetchpriority={eager ? 'high' : undefined}
		decoding="async"
		data-fallback={isFallback ? 'true' : 'false'}
		data-testid="track-artwork"
		{@attach markIfComplete}
		onload={(event) => { loadedSrc = shownSrc; onload?.(event); }}
		onerror={handleError}
	/>
{/if}

<style>
	img {
		aspect-ratio: 1;
		transition: opacity var(--nt-dur-fade) ease-out;
	}
	img:not(.tinted) { opacity: 0; }
	img.loaded { opacity: 1; }
	@media (prefers-reduced-motion: reduce) { img { transition: none; } }
</style>
