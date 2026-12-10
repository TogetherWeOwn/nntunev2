<script lang="ts">
	import { untrack } from 'svelte';
	import { EngineAudio } from './engineAudio.js';
	import type { ProtectedViewProps } from './play.js';

	let { mediaRevision, streamUrl, play, attachNativeAudio, notice }: ProtectedViewProps = $props();

	// The node only hosts the attachment: the sound comes from the engine, so nothing here is an <audio> element.
	function host(node: HTMLElement) {
		const audio = untrack(() => new EngineAudio(node, streamUrl, play, notice));
		// iOS keeps Web Audio playing in the background only for a playback session.
		const session: { type?: string } | undefined = (navigator as Navigator & { audioSession?: { type?: string } }).audioSession;
		if (session) session.type = 'playback';
		const detach = untrack(() => attachNativeAudio(audio));
		audio.announce();
		return () => {
			detach();
			audio.destroy();
		};
	}
</script>

{#key mediaRevision}
	<div {@attach host} data-testid="audio-player" data-protected hidden></div>
{/key}
