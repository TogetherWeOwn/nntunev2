<script lang="ts">
	import '#lib/design/page.css';
	import { onMount } from 'svelte';
	import { PUBLIC_API_BASE_URL } from '$app/env/public';
	import Icon from '#lib/design/Icon.svelte';
	import { ApiClient } from '#lib/api/client.js';
	import { MAX_TRACK_BYTES, completeFailure, isReleaseId, publishedMessage, trackFailure } from '#lib/api/albums.js';
	import { observeAccountSession, type AccountSession as Fence } from '#lib/auth-fence.js';
	import { subscribeLocalAuthTransition } from '#lib/auth-transition.js';
	import { LIBRARY_AUTH_TRANSITION_KEY } from '#lib/library/cache.js';

	const account = observeAccountSession(clear);
	const unavailable = 'Album upload is unavailable. Reload this page to check access again.';
	let request = $state<AbortController>();
	let heading: HTMLHeadingElement;
	let picker: HTMLInputElement;
	let release = $state('');
	let uploads = $state<{ name: string; message: string }[]>([]);
	let progress = $state('');
	let result = $state('');
	let error = $state('');

	function clear(message = unavailable) {
		if (request && heading?.parentElement?.contains(document.activeElement)) heading.focus();
		request?.abort();
		request = undefined;
		progress = result = '';
		error = message;
	}

	onMount(() => {
		const unsubscribe = subscribeLocalAuthTransition(() => clear());
		return () => { account.dispose(); unsubscribe(); clear(''); };
	});

	function releaseId(): string | undefined {
		const id = release.trim();
		if (isReleaseId(id)) return id;
		error = 'Enter the release MusicBrainz ID in lowercase, like 0f2b8e5c-1c2d-4e3f-9a8b-7c6d5e4f3a21.';
	}

	/** Sends one request inside the account fence; undefined means the session ended before it started. */
	async function send<T>(fence: Fence, attempt: AbortController, work: (client: ApiClient) => Promise<T>) {
		const sent = await fence.run(() => attempt.signal.aborted ? undefined : {
			result: work(new ApiClient({ baseUrl: PUBLIC_API_BASE_URL, session: { owner: fence } }))
		});
		return sent && await sent.result;
	}

	async function begin(): Promise<[Fence, AbortController] | undefined> {
		account.prepare();
		const attempt = new AbortController();
		request = attempt;
		const fence = await account.capture();
		if (!fence || attempt.signal.aborted) {
			if (!attempt.signal.aborted) clear();
			return;
		}
		return [fence, attempt];
	}

	async function upload(event: SubmitEvent) {
		event.preventDefault();
		if (request) return;
		error = progress = result = '';
		const id = releaseId();
		const files = Array.from(picker.files ?? []);
		if (!id) return;
		if (!files.length) {
			error = 'Choose the FLAC files for the whole album.';
			return;
		}
		uploads = files.map(({ name }) => ({ name, message: 'Waiting' }));
		const started = await begin();
		if (!started) return;
		const [fence, attempt] = started;
		let held = 0;
		try {
			for (const [index, file] of files.entries()) {
				if (attempt.signal.aborted) return;
				uploads[index].message = 'Uploading';
				progress = `Uploading file ${index + 1} of ${files.length}…`;
				if (!file.size || !/\.flac$/i.test(file.name)) {
					uploads[index].message = 'Not a tagged FLAC file, or it changed during upload.';
					continue;
				}
				if (file.size > MAX_TRACK_BYTES) {
					uploads[index].message = 'This track is too large to upload.';
					continue;
				}
				try {
					const track = await send(fence, attempt, (client) => client.putAlbumTrack(id, file, attempt.signal));
					if (!track) return void (attempt.signal.aborted || clear());
					if (attempt.signal.aborted) return;
					uploads[index].message = `Disc ${track.disc}, track ${track.track} held`;
					held++;
				} catch (cause) {
					if (attempt.signal.aborted) return;
					const failure = trackFailure(cause);
					uploads[index].message = failure.message;
					if (failure.lost) return clear(failure.message);
				}
			}
			progress = held === files.length
				? `All ${held} files are held. Select Complete album to publish.`
				: `${held} of ${files.length} files are held. Upload the album again after fixing the others; finished tracks are skipped.`;
		} finally {
			if (request === attempt) request = undefined;
		}
	}

	async function complete() {
		if (request) return;
		error = progress = result = '';
		const id = releaseId();
		if (!id) return;
		const started = await begin();
		if (!started) return;
		const [fence, attempt] = started;
		try {
			const published = await send(fence, attempt, (client) => client.completeAlbum(id, attempt.signal));
			if (!published) return void (attempt.signal.aborted || clear());
			if (!attempt.signal.aborted) result = publishedMessage(published);
		} catch (cause) {
			if (attempt.signal.aborted) return;
			const failure = completeFailure(cause);
			if (failure.lost) clear(failure.message);
			else error = failure.message;
		} finally {
			if (request === attempt) request = undefined;
		}
	}
</script>

<svelte:window onpagehide={() => clear('')} onstorage={({ key }) => { if (key === LIBRARY_AUTH_TRANSITION_KEY) clear(); }} />
<svelte:head><title>NNTune — Upload an album</title></svelte:head>

<main class="nt-page nt-page--wide" id="main-content">
	<h1 class="nt-workbench-title" tabindex="-1" bind:this={heading}>Upload an album</h1>
	<p>Upload every FLAC file of one release. Nothing is published until you complete the album, and a single track can’t be published on its own.</p>
	<form class="nt-panel" onsubmit={upload}>
		<label class="nt-field">Release MusicBrainz ID
			<input bind:value={release} autocomplete="off" spellcheck="false" placeholder="0f2b8e5c-1c2d-4e3f-9a8b-7c6d5e4f3a21" />
		</label>
		<label class="nt-field">FLAC files
			<input type="file" accept=".flac,audio/flac,audio/x-flac" multiple bind:this={picker} />
		</label>
		<div class="nt-actions">
			<button class="nt-button" aria-disabled={!!request}><Icon name="upload" size={18} /> Upload album</button>
			<button type="button" class="nt-button nt-button--ghost" aria-disabled={!!request} onclick={complete}>Complete album</button>
		</div>
	</form>
	<div role="status">{request && !progress ? 'Working…' : progress || result}</div>
	{#if error}<p role="alert">{error}</p>{/if}
	{#if uploads.length}
		<ul class="nt-rows" role="list" aria-label="Upload results">
			{#each uploads as { name, message }}
				<li class="nt-row"><bdi>{name}</bdi> · {message}</li>
			{/each}
		</ul>
	{/if}
</main>

<style>
	form { max-inline-size: 32rem; }
	input[type='file'] { padding-block: var(--nt-space-px-8); }
	button[aria-disabled='true'] { opacity: 0.65; cursor: wait; }
	.nt-row { overflow-wrap: anywhere; }
</style>
