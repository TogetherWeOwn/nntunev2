<script lang="ts">
	let { checked, onchange, id, labelledby, describedby, testid, disabled = false }: {
		checked: boolean;
		onchange: (next: boolean) => void;
		id?: string;
		labelledby: string;
		describedby?: string;
		testid?: string;
		disabled?: boolean;
	} = $props();
</script>

<button type="button" class="switch" role="switch" {id} aria-checked={checked} aria-labelledby={labelledby}
	aria-describedby={describedby} data-testid={testid} {disabled} onclick={() => onchange(!checked)}>
	<span></span>
</button>

<style>
	.switch.switch {
		display: block;
		flex: none;
		position: relative;
		inline-size: 2.75rem;
		block-size: 1.5rem;
		min-block-size: 0;
		padding: 0;
		border: 0;
		border-radius: var(--nt-radius-pill);
		background: var(--nt-surface-tint-press);
		box-shadow: inset 0 0 0 1px var(--nt-fg-muted);
		cursor: pointer;
		transition: background-color var(--nt-dur-fast);
	}
	.switch.switch:hover:enabled { background: var(--nt-surface-tint-press); }
	.switch.switch[aria-checked='true'], .switch.switch[aria-checked='true']:hover:enabled { background: var(--nt-accent); box-shadow: none; }
	.switch:focus-visible { outline: var(--nt-focus-ring-width) solid var(--nt-focus-ring); outline-offset: var(--nt-focus-ring-offset); }
	.switch:disabled { cursor: default; opacity: .6; }
	span {
		position: absolute;
		inset-block-start: 0.1875rem;
		inset-inline-start: 0.1875rem;
		inline-size: 1.125rem;
		block-size: 1.125rem;
		border-radius: 50%;
		background: var(--nt-fg);
		transition: transform var(--nt-dur-fast);
	}
	.switch[aria-checked='true'] span { background: var(--nt-accent-fg); transform: translateX(1.25rem); }
	@media (pointer: coarse) {
		.switch::after { content: ''; position: absolute; inset: -0.6875rem -0.25rem; }
	}
	@media (prefers-reduced-motion: reduce) { .switch, span { transition: none; } }
</style>
