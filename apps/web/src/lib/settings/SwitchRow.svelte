<script lang="ts">
	let { id, label, hint, checked, disabled = false, onclick }: {
		id: string;
		label: string;
		hint: string;
		checked: boolean;
		disabled?: boolean;
		onclick: () => void;
	} = $props();
</script>

<div class="nt-row">
	<div>
		<label for={id} id="{id}-label">{label}</label>
		<p id="{id}-hint">{hint}</p>
	</div>
	<button type="button" class="switch" {id} role="switch" aria-checked={checked}
		aria-labelledby="{id}-label" aria-describedby="{id}-hint" {disabled} {onclick}><span></span></button>
</div>

<style>
	.nt-row label { font-weight: var(--nt-weight-strong); }
	.nt-row p { margin: var(--nt-space-px-4) 0 0; color: var(--nt-fg-muted); font-size: var(--nt-text-sm); }
	.nt-row button.switch { flex: none; position: relative; inline-size: 2.75rem; min-block-size: 0; block-size: 1.5rem; padding: 0; border: 0; border-radius: var(--nt-radius-pill); background: var(--nt-surface-tint-press); box-shadow: inset 0 0 0 1px var(--nt-fg-muted); cursor: pointer; transition: background-color 120ms; }
	.nt-row button.switch:hover:enabled { background: var(--nt-surface-tint-press); }
	.nt-row button.switch[aria-checked='true'], .nt-row button.switch[aria-checked='true']:hover:enabled { background: var(--nt-accent); box-shadow: none; }
	.nt-row button.switch:focus-visible { outline: var(--nt-focus-ring-width) solid var(--nt-focus-ring); outline-offset: var(--nt-focus-ring-offset); }
	.nt-row button.switch:disabled { cursor: default; }
	.switch span { position: absolute; inset-block-start: 0.1875rem; inset-inline-start: 0.1875rem; inline-size: 1.125rem; block-size: 1.125rem; border-radius: 50%; background: var(--nt-fg); transition: transform 120ms; }
	.switch[aria-checked='true'] span { background: var(--nt-accent-fg); transform: translateX(1.25rem); }
	@media (prefers-reduced-motion: reduce) { .nt-row button.switch, .switch span { transition: none; } }
</style>
