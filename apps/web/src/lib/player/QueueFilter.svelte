<script lang="ts">
	let { filterQuery = $bindable() }: { filterQuery: string } = $props();
</script>

<div class="queue-filter">
	<label for="queue-filter-input">Filter queue</label>
	<input
		id="queue-filter-input"
		type="search"
		bind:value={filterQuery}
		onkeydown={(event) => {
			if (event.key !== 'Escape' || !filterQuery || event.isComposing) return;
			event.preventDefault();
			filterQuery = '';
		}}
	/>
	<button type="button" onclick={() => (filterQuery = '')}>Clear queue filter</button>
</div>

<style>
	.queue-filter {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--nt-space-2);
	}

	.queue-filter input {
		flex: 1 1 12rem;
		min-width: 0;
		max-width: 100%;
		min-height: 2.75rem;
		padding: var(--nt-space-2) var(--nt-space-3);
		font: inherit;
		color: var(--nt-fg);
		background: var(--nt-bg-raised);
		border: 1px solid var(--nt-border);
		border-radius: var(--nt-radius);
	}

	/* Visible keyboard focus ring even where the app stylesheet is absent
	 * (mounted test parent); the app's own :focus-visible agrees with this. */
	.queue-filter input:focus-visible {
		outline: 2px solid var(--nt-accent);
		outline-offset: 2px;
	}

	/* Touch-sized clear action matching the input row. */
	.queue-filter button {
		min-height: 2.75rem;
		padding: var(--nt-space-2) var(--nt-space-3);
		font: inherit;
	}
</style>
