<script lang="ts">
	import type { DeviceKind } from './devicesApi.js';

	// Drawn here, not in `design/icons.ts`, so the shared icon table stays out of Connect's way.
	let { kind = 'desktop', size = 18 }: { kind?: DeviceKind; size?: number } = $props();
</script>

<svg viewBox="0 0 24 24" width={size} height={size} fill="none" stroke="currentColor" stroke-width="2"
	stroke-linecap="round" stroke-linejoin="round" focusable="false" aria-hidden="true">
	{#if kind === 'phone'}
		<rect x="7" y="2.5" width="10" height="19" rx="2" /><path d="M11 18.5h2" />
	{:else if kind === 'tablet'}
		<rect x="4.5" y="3" width="15" height="18" rx="2" /><path d="M11 18h2" />
	{:else}
		<rect x="3" y="4" width="18" height="12" rx="2" /><path d="M8 20h8M12 16v4" />
	{/if}
</svg>
