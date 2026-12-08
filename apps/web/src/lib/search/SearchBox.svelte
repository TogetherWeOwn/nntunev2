<script lang="ts">
	/** The search input and its typeahead listbox (WAI-ARIA combobox, list autocomplete). The behaviour
	 * loads on the first keystroke so it stays out of every route's first load. Enter with no
	 * highlighted suggestion submits the surrounding form. */
	let { value = $bindable(''), label, placeholder, maxlength, oninput, onpick }: {
		value?: string; label: string; placeholder: string; maxlength?: number;
		oninput?: () => void; onpick?: () => void;
	} = $props();

	const uid = $props.id();
	const id = `suggest-${uid}`;
	let input: HTMLInputElement, list: HTMLElement, status: HTMLElement;
	let typeahead: Promise<{ schedule(): void; destroy(): void }> | undefined;

	function typed() {
		oninput?.();
		typeahead ??= import('./typeahead.js').then((m) => m.attachTypeahead(input, list, status, onpick));
		void typeahead.then((t) => t.schedule(), () => {});
	}
	$effect(() => () => void typeahead?.then((t) => t.destroy(), () => {}));
</script>

<input bind:this={input} bind:value type="search" name="q" role="combobox" aria-label={label} {placeholder} {maxlength}
	autocomplete="off" aria-autocomplete="list" aria-expanded="false" aria-controls={id} oninput={typed} />
<ul bind:this={list} {id} role="listbox" aria-label={`${label} suggestions`} hidden></ul>
<p bind:this={status} aria-live="polite" class="nt-visually-hidden"></p>

<style>
	ul { position: absolute; inset-inline: 0; inset-block-start: calc(100% + 0.25rem); z-index: 20; margin: 0; padding: var(--nt-space-px-8); max-block-size: 70vh; overflow-y: auto; list-style: none; border-radius: 0.5rem; background: var(--nt-shell-elevated, var(--nt-bg)); box-shadow: 0 0.5rem 1.5rem rgb(0 0 0 / 0.4); color: var(--nt-fg); text-align: start; }
	ul[hidden] { display: none; }
	ul :global(li) { display: grid; padding: var(--nt-space-px-8) var(--nt-space-px-12); border-radius: 0.25rem; cursor: pointer; }
	ul :global(li:hover), ul :global(li[aria-selected='true']) { background: var(--nt-surface-tint-hover); }
	ul :global(span:last-child) { color: var(--nt-fg-muted); font-size: var(--nt-text-sm); }
</style>
