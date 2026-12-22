<script lang="ts">
	import { page } from '$app/state';
	import MixHub from './MixHub.svelte';
	import MixView from './MixView.svelte';
</script>

{#if page.params.id}<MixView id={page.params.id} />{:else}<MixHub />{/if}
