<script lang="ts">
	import type { PageProps } from './$types';
	import NotificationsSection from './NotificationsSection.svelte';
	import PrivacySection from './PrivacySection.svelte';
	import ProfileSection from './ProfileSection.svelte';

	let { data }: PageProps = $props();
</script>

{#if data.section === 'profile'}
	<ProfileSection />
{:else if data.section === 'notifications'}
	<NotificationsSection />
{:else}
	<PrivacySection />
{/if}
