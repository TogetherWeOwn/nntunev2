<script lang="ts">
	import { onMount, untrack } from 'svelte';
	import { ApiError, GENDERS, needsReload, type Gender } from '#lib/api/client.js';
	import { listener } from '#lib/listener/index.svelte.js';
	import { countryOptions } from '#lib/settings/countries.js';
	import { memberSettings } from '#lib/settings/member-settings.svelte.js';
	import ErrorReference from '#lib/shell/ErrorReference.svelte';

	const genderLabels: Record<Gender, string> = {
		woman: 'Woman', man: 'Man', non_binary: 'Non-binary', something_else: 'Something else', prefer_not_to_say: 'Prefer not to say'
	};
	let countries = $state<{ code: string; name: string }[]>([]);
	let country = $state('');
	let birthday = $state('');
	let gender = $state<Gender | ''>('');
	let settled = $state(false);
	let saving = $state(false);
	let saved = $state(false);
	let edited = false;
	let failure = $state<{ reference?: string; reload: boolean } | null>(null);
	const today = new Date().toISOString().slice(0, 10);

	onMount(() => {
		countries = countryOptions();
	});
	$effect(() => {
		const revision = listener.revision;
		settled = false;
		void untrack(() => memberSettings.load()).then(() => { if (listener.revision === revision) settled = true; });
	});
	$effect(() => {
		if (!memberSettings.loaded) {
			// What was said here was said to the listener before.
			edited = saved = false;
			failure = null;
			return;
		}
		const value = memberSettings.value;
		untrack(() => {
			if (edited) return;
			country = value.country ?? '';
			birthday = value.birthday ?? '';
			gender = value.gender ?? '';
		});
	});

	async function save(event: SubmitEvent) {
		event.preventDefault();
		if (saving) return;
		saving = true;
		saved = false;
		failure = null;
		try {
			await memberSettings.update({ country: country || null, birthday: birthday || null, gender: gender || null });
			saved = true;
			edited = false;
		} catch (cause) {
			failure = { reload: needsReload(cause), reference: cause instanceof ApiError ? cause.requestId : undefined };
		} finally {
			saving = false;
		}
	}
</script>

<svelte:head><title>NNTune — Profile</title></svelte:head>

<h1 class="nt-workbench-title">Profile</h1>
<p class="nt-page-lead">Everything here is optional. Only you see it, and we never share it.</p>
{#if settled && memberSettings.loaded}
	<form onsubmit={save} oninput={() => ((saved = false), (edited = true))} data-testid="profile-form">
		<div class="field">
			<label for="profile-country">Country or region</label>
			<select id="profile-country" value={country} onchange={(event) => (country = event.currentTarget.value)}>
				<option value="">Prefer not to say</option>
				{#each countries as { code, name } (code)}<option value={code}>{name}</option>{/each}
			</select>
		</div>
		<div class="field">
			<label for="profile-birthday">Birthday</label>
			<input id="profile-birthday" type="date" max={today} value={birthday} oninput={(event) => (birthday = event.currentTarget.value)} />
		</div>
		<fieldset>
			<legend>Gender</legend>
			{#each GENDERS as option (option)}
				<label class="choice"><input type="radio" name="profile-gender" value={option} checked={gender === option} onchange={() => (gender = option)} /> {genderLabels[option]}</label>
			{/each}
		</fieldset>
		<div class="actions">
			<button class="nt-button" type="submit" disabled={saving}>{saving ? 'Saving…' : 'Save'}</button>
			<span role="status">{saved ? 'Saved.' : ''}</span>
		</div>
	</form>
{:else if settled && !failure}
	<p role="alert">We couldn’t load your profile. Reload the page to try again, or <a href="/login">sign in</a>.</p>
{:else if !settled}
	<p role="status">Loading your profile…</p>
{/if}
{#if failure}
	<p role="alert">We couldn’t save your profile. {failure.reload ? 'Reload this page' : 'Check the details'} and try again.
		{#if failure.reference}<ErrorReference reference={failure.reference} />{/if}</p>
{/if}

<style>
	form { display: grid; gap: var(--nt-space-px-24); max-inline-size: 30rem; }
	.field { display: grid; gap: var(--nt-space-px-4); }
	label { font-weight: var(--nt-weight-strong); }
	select, input[type='date'] { inline-size: 100%; }
	fieldset { display: grid; gap: var(--nt-space-px-4); min-inline-size: 0; margin: 0; padding: 0; border: 0; }
	legend { padding: 0; margin-block-end: var(--nt-space-px-4); font-weight: var(--nt-weight-strong); }
	.choice { display: flex; align-items: center; gap: var(--nt-space-px-8); min-block-size: 2.75rem; font-weight: normal; }
	.choice input { flex: none; inline-size: 1.25rem; min-block-size: 0; block-size: 1.25rem; margin: 0; padding: 0; accent-color: var(--nt-accent); }
	.choice input:focus-visible { outline: var(--nt-focus-ring-width) solid var(--nt-focus-ring); outline-offset: var(--nt-focus-ring-offset); }
	.actions { display: flex; flex-wrap: wrap; align-items: center; gap: var(--nt-space-px-16); }
</style>
