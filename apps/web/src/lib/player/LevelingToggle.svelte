<script lang="ts">
	interface Props {
		enabled: boolean;
		onchange?: (enabled: boolean) => void;
	}

	let { enabled, onchange }: Props = $props();
</script>

<button
	type="button"
	data-testid="leveling-toggle"
	aria-pressed={enabled}
	aria-label="Loudness leveling: {enabled ? 'On' : 'Off'}"
	onclick={() => onchange?.(!enabled)}
>
	Loudness leveling: {enabled ? 'On' : 'Off'}
</button>
