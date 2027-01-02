<script lang="ts">
	import { page } from '$app/state';
	import ShellIcon from '#lib/design/ShellIcon.svelte';
	import ErrorReference from '#lib/shell/ErrorReference.svelte';

	const status = $derived(page.status);
	const isNotFound = $derived(status === 404);
</script>

<svelte:head>
	<title>{isNotFound ? 'NNTune — Page not found' : 'NNTune — Something went wrong'}</title>
	<meta
		name="description"
		content={isNotFound
			? 'This NNTune page does not exist. Go back to your library or sign in.'
			: 'Something went wrong on our side. Try again, or head back to your library.'}
	/>
</svelte:head>

<main class="nt-public-container nt-public-page nt-public-page--narrow nt-public-card nt-public-stack" data-testid="error-page">
	<span class="nt-public-icon"><ShellIcon name="alert-triangle" /></span>
	<h1>{isNotFound ? '404 — Page not found' : `${status} — Something went wrong`}</h1>
	<p role={isNotFound ? undefined : 'alert'}>
		{isNotFound
			? 'NNTune could not find this page. Head back to your library to keep listening, or sign in to continue.'
			: 'NNTune hit a problem loading this page. Try again, or head back to your library to keep listening.'}
	</p>
	{#if page.error?.request_id}
		<p><ErrorReference reference={page.error.request_id} /></p>
	{/if}
	<div class="nt-public-actions">
		{#if !isNotFound}
			<button class="nt-button" type="button" onclick={() => window.location.reload()}>Reload</button>
		{/if}
		<a class="nt-button" href="/library">Back to your library</a>
		<a class="nt-button nt-button--ghost" href="/login">Sign in</a>
	</div>
</main>
