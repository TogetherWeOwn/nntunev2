<script lang="ts">
	import { readDaylist, type OwnedDaylist } from '#lib/catalogue/daylist.js';
	import MediaCard from '#lib/catalogue/MediaCard.svelte';
	import Shelf from '#lib/catalogue/Shelf.svelte';
	import { artAt } from '#lib/library/art.js';
	import { listener } from '#lib/listener/index.svelte.js';

	let daylist = $state.raw<OwnedDaylist | null>(null);

	$effect(() => {
		void listener.revision;
		daylist = null;
		const abort = new AbortController();
		const { signal } = abort;
		void listener.acquire(signal).then((owner) => {
			if (!owner || signal.aborted) return;
			return readDaylist(owner, -new Date().getTimezoneOffset(), signal).then(
				(loaded) => { if (!signal.aborted && owner.isCurrent()) daylist = loaded.tracks.length ? loaded : null; },
				() => { if (!signal.aborted && owner.isCurrent()) daylist = null; }
			);
		});
		return () => abort.abort();
	});
</script>

{#if daylist}
	<Shelf title="Your Daylist">
		<MediaCard title={daylist.title} lines={daylist.subtitle ? [daylist.subtitle] : []} art={artAt(daylist.tracks[0]?.art_url ?? null, 250)} href="/daylist" />
	</Shelf>
{/if}
