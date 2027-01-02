<script lang="ts">
	import { onDestroy, untrack } from 'svelte';
	import { ApiError, needsReload } from '#lib/api/client.js';
	import { listener, type ListenerOwner } from '#lib/listener/index.svelte.js';
	import { memberSettings } from '#lib/settings/member-settings.svelte.js';
	import SwitchRow from '#lib/settings/SwitchRow.svelte';
	import ErrorReference from '#lib/shell/ErrorReference.svelte';

	let settled = $state(false);
	let saveFailure = $state<{ reference?: string; reload: boolean } | null>(null);
	let exporting = $state(false);
	let exported = $state(false);
	let exportFailure = $state<{ message: string; reference?: string } | null>(null);
	let abort: AbortController | undefined;
	let downloadOwner: ListenerOwner | undefined;

	$effect(() => {
		const revision = listener.revision;
		settled = false;
		saveFailure = null;
		void untrack(() => memberSettings.load()).then(() => { if (listener.revision === revision) settled = true; });
	});
	$effect(() => listener.onSwitch((reason, retired) => {
		if (reason === 'expired' && (!retired || retired !== downloadOwner)) return;
		abort?.abort();
		downloadOwner = undefined;
		exporting = false;
		exported = false;
		exportFailure = null;
	}));
	onDestroy(() => { abort?.abort(); });

	async function toggleTailored() {
		saveFailure = null;
		await memberSettings.update({ tailored_recommendations: !memberSettings.value.tailored_recommendations }).catch((cause: unknown) => {
			saveFailure = { reload: needsReload(cause), reference: cause instanceof ApiError ? cause.requestId : undefined };
		});
	}

	function exportFailureText(status: number) {
		if (status === 429) return 'You asked for a download a moment ago. Try again in a little while.';
		if (status === 413) return 'Your account has more data than one download can hold. Contact us for a full copy.';
		return 'We couldn’t prepare your download. Try again.';
	}

	async function download() {
		if (exporting) return;
		exporting = true;
		exported = false;
		exportFailure = null;
		downloadOwner = undefined;
		const controller = (abort = new AbortController());
		const { signal } = controller;
		try {
			const owner = await listener.forPress(signal);
			if (signal.aborted || owner === null) return;
			if (!owner) throw new Error('No account session');
			downloadOwner = owner;
			const { blob, filename } = await owner.api.exportMyData(signal);
			if (signal.aborted || !owner.isCurrent()) return;
			const url = URL.createObjectURL(blob);
			const link = Object.assign(document.createElement('a'), { href: url, download: filename });
			document.body.append(link);
			link.click();
			link.remove();
			setTimeout(() => URL.revokeObjectURL(url), 60_000);
			exported = true;
		} catch (cause) {
			if (signal.aborted) return;
			exportFailure = cause instanceof ApiError
				? { message: exportFailureText(cause.status), reference: cause.requestId }
				: { message: 'We couldn’t prepare your download. Try again.' };
		} finally {
			if (abort === controller) {
				abort = undefined;
				downloadOwner = undefined;
				exporting = false;
			}
		}
	}
</script>

<svelte:head><title>NNTune — Privacy</title></svelte:head>

<h1 class="nt-workbench-title">Privacy</h1>
<section aria-labelledby="privacy-tailored-heading">
	<h2 class="nt-workbench-heading" id="privacy-tailored-heading">Recommendations</h2>
	<SwitchRow id="tailored-recommendations" label="Tailored recommendations"
		hint="Use what you listen to for mixes made for you. Turn off and your listening isn’t used for them. Your listening history stays as it is."
		checked={memberSettings.value.tailored_recommendations} disabled={!memberSettings.loaded} onclick={toggleTailored} />
	{#if saveFailure}
		<p role="alert">We couldn’t save this setting. {saveFailure.reload ? 'Reload this page and try' : 'Try'} again.
			{#if saveFailure.reference}<ErrorReference reference={saveFailure.reference} />{/if}</p>
	{:else if settled && !memberSettings.loaded}
		<p role="alert">We couldn’t load this setting. Reload the page to try again, or <a href="/login">sign in</a>.</p>
	{/if}
</section>
<section aria-labelledby="privacy-export-heading">
	<h2 class="nt-workbench-heading" id="privacy-export-heading">Download your data</h2>
	<p class="nt-page-lead">Get a copy of the data in your account as a zip file. This only downloads a copy. Nothing is deleted from your account.</p>
	<button class="nt-button" type="button" onclick={download} disabled={exporting}>{exporting ? 'Preparing your download…' : 'Download your data'}</button>
	<p role="status">{exporting ? 'Preparing your download. This can take a moment.' : exported ? 'Your download has started.' : ''}</p>
	{#if exportFailure}
		<p role="alert">{exportFailure.message}
			{#if exportFailure.reference}<ErrorReference reference={exportFailure.reference} />{/if}</p>
	{/if}
</section>
