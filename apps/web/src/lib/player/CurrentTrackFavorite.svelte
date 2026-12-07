<script lang="ts">
	import type { Action } from 'svelte/action';
	import Icon from '../design/Icon.svelte';
	import type { createCurrentTrackFavorite } from './currentTrackFavorite.svelte.js';
	import type { QueueState } from './queue.js';
	let { currentFavorite, snapshot, statusOnly = false, compact = false }: {
		currentFavorite: ReturnType<typeof createCurrentTrackFavorite>; snapshot: QueueState; statusOnly?: boolean; compact?: boolean;
	} = $props();
	const target = $derived(currentFavorite.view(snapshot));
	const feedback = $derived(currentFavorite.feedback(target));
	$effect(() => { if (statusOnly) currentFavorite.reconcileFeedback(target); });
	const activateRendered: Action<HTMLButtonElement, NonNullable<typeof target>> = (button, rendered) => {
		const listeners = new AbortController(), capture = { capture: true, signal: listeners.signal };
		const hits = (event: Event) => event.composedPath().includes(button);
		const pointers = new Map<string, { id: number; intent: typeof rendered }>(); // Match the originating touch or pen press.
		const takePointer = ({ pointerId, pointerType }: PointerEvent) => {
			const press = pointers.get(pointerType);
			if (press?.id !== pointerId) return;
			pointers.delete(pointerType);
			return press.intent;
		};
		let mouse: typeof rendered | undefined, mouseRelease: typeof rendered | undefined, space: typeof rendered | undefined;
		let legacyRelease: PointerEvent | undefined, release: ReturnType<typeof setTimeout> | undefined;
		const clearSpace = () => { clearTimeout(release); release = space = undefined; };
		const intents = new WeakMap<Event, typeof rendered>();
		window.addEventListener('pointerdown', (event) => {
			if (!event.isPrimary || event.button !== 0) return;
			if (event.isTrusted) mouseRelease = legacyRelease = undefined;
			if (event.pointerType === 'mouse') mouse = hits(event) ? rendered : undefined;
			else if (hits(event)) pointers.set(event.pointerType, { id: event.pointerId, intent: rendered });
			else takePointer(event);
		}, capture);
		window.addEventListener('pointercancel', (event) => {
			if (event.pointerType === 'mouse') mouse = undefined; else takePointer(event);
		}, capture);
		// Chords emit mouse button events without another pointerdown/pointerup.
		window.addEventListener('mousedown', (event) => {
			if (event.isTrusted && event.button === 0 && (event.buttons !== 1 || !mouse)) mouse = hits(event) ? rendered : undefined;
		}, capture);
		window.addEventListener('mouseup', (event) => {
			if (!event.isTrusted || event.button !== 0) return;
			mouseRelease = hits(event) ? mouse : undefined;
			mouse = undefined;
		}, capture);
		window.addEventListener('pointerup', (event) => {
			if (event.isTrusted && event.isPrimary && event.button === 0) legacyRelease = hits(event) ? event : undefined;
		}, capture);
		window.addEventListener('keydown', (event) => {
			if (event.key === ' ' && !event.repeat && hits(event)) { clearSpace(); space = rendered; }
		}, capture);
		button.addEventListener('blur', clearSpace, { signal: listeners.signal });
		window.addEventListener('keyup', (event) => {
			if (event.key === ' ' && space) release = setTimeout(clearSpace, 0); // Expire if the click never follows.
		}, capture);
		window.addEventListener('click', (event) => {
			const fromPointer = event.isTrusted && (event.detail > 0 || ('pointerType' in event && !!event.pointerType));
			const fromSpace = event.isTrusted && !fromPointer && release !== undefined;
			const pointer = 'pointerType' in event ? event as PointerEvent : legacyRelease;
			const intent = fromPointer ? (pointer && pointer.pointerType !== 'mouse' ? takePointer(pointer) : mouseRelease) : fromSpace ? space : undefined;
			if (fromPointer) mouseRelease = legacyRelease = undefined;
			if (fromSpace) clearSpace();
			if (hits(event)) intents.set(event, intent ?? rendered);
		}, capture);
		button.addEventListener('click', (event) => {
			const intent = intents.get(event);
			intents.delete(event);
			if (intent && !event.defaultPrevented) void currentFavorite.activate(intent);
		}, { signal: listeners.signal });
		return { update(next) { rendered = next; }, destroy() { clearSpace(); listeners.abort(); } };
	};
</script>
{#if statusOnly}
	<p aria-live="polite" aria-atomic="true" data-testid="player-favorite-status">{#if feedback}{#key feedback.edit}{feedback.text}{/key}{/if}</p>
{:else if target && !target.loading}
	<button type="button" class="nt-button nt-button--ghost" class:compact data-testid="player-favorite"
		aria-label={`Favorite ${target.title}`} aria-pressed={target.pressed} use:activateRendered={target}>
		{#if compact}<Icon name={target.pressed ? 'heart-filled' : 'heart'} size={18} />
		{:else}<span aria-hidden="true">{target.pressed ? '★' : '☆'}</span> Favorite{/if}
	</button>
{/if}
<style>
	button { min-height: 2.75rem; }
	.compact { display: grid; place-items: center; inline-size: 2.36rem; min-block-size: 2.36rem; padding: 0; border-radius: 50%; }
	.compact[aria-pressed='true'] { background: var(--nt-accent-tint); color: var(--nt-accent); }
	p { margin: 0; overflow-wrap: anywhere; }
	p:empty { position: absolute; }
</style>
