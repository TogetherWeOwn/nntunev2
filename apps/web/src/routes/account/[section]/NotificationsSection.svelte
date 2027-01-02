<script lang="ts">
	import { untrack } from 'svelte';
	import { ApiError, needsReload, type MemberSettings } from '#lib/api/client.js';
	import { listener } from '#lib/listener/index.svelte.js';
	import { memberSettings } from '#lib/settings/member-settings.svelte.js';
	import SwitchRow from '#lib/settings/SwitchRow.svelte';
	import ErrorReference from '#lib/shell/ErrorReference.svelte';

	let settled = $state(false);
	let failure = $state<{ reference?: string; reload: boolean } | null>(null);
	$effect(() => {
		const revision = listener.revision;
		settled = false;
		// A refused press can itself reveal a switch. Keep its retry message while settings reload.
		if (untrack(() => failure?.reference)) failure = null;
		void untrack(() => memberSettings.load()).then(() => { if (listener.revision === revision) settled = true; });
	});

	async function toggle(key: 'email_news' | 'email_new_music') {
		const at = listener.revision;
		failure = null;
		await memberSettings.update({ [key]: !memberSettings.value[key] } satisfies Partial<MemberSettings>).catch((cause: unknown) => {
			failure = {
				reload: needsReload(cause),
				reference: listener.revision === at && cause instanceof ApiError ? cause.requestId : undefined
			};
		});
	}
</script>

<svelte:head><title>NNTune — Notifications</title></svelte:head>

<h1 class="nt-workbench-title">Notifications</h1>
<p class="nt-page-lead">We always email you what you need to sign in: sign-in links and sign-up codes. You can’t turn those off.</p>
<p class="nt-page-lead">We don’t send news or new music emails yet. Your choices below are saved now and will apply when we start.</p>
<section aria-labelledby="notifications-email-heading">
	<h2 class="nt-workbench-heading" id="notifications-email-heading">Optional emails</h2>
	<SwitchRow id="email-news" label="News about NNTune" hint="Occasional updates about what’s new in the app."
		checked={memberSettings.value.email_news} disabled={!memberSettings.loaded} onclick={() => toggle('email_news')} />
	<SwitchRow id="email-new-music" label="New music" hint="A heads-up when new songs arrive in the catalogue."
		checked={memberSettings.value.email_new_music} disabled={!memberSettings.loaded} onclick={() => toggle('email_new_music')} />
	{#if failure}
		<p role="alert">We couldn’t save this choice. {failure.reload ? 'Reload this page and try' : 'Try'} again.
			{#if failure.reference}<ErrorReference reference={failure.reference} />{/if}</p>
	{:else if settled && !memberSettings.loaded}
		<p role="alert">We couldn’t load your choices. Reload the page to try again, or <a href="/login">sign in</a>.</p>
	{/if}
</section>
