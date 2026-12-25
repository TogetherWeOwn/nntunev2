<script lang="ts">
	import { onDestroy } from 'svelte';

	let { reference }: { reference: string } = $props();
	const id = $props.id();
	let feedback = $state('');
	let timer: ReturnType<typeof setTimeout>;
	let lastMessage = '';

	async function copy() {
		let message: string;
		const copied = reference;
		try {
			await navigator.clipboard.writeText(copied);
			message = 'Copied';
		} catch {
			message = 'Copy failed';
		}
		if (copied !== reference) return;
		clearTimeout(timer);
		feedback = message === lastMessage ? message + '\u00a0' : message;
		lastMessage = feedback;
		timer = setTimeout(() => (feedback = ''), 2000);
	}

	onDestroy(() => clearTimeout(timer));
</script>

<span>
	<span>Give us this code if you contact support.</span>
	<code {id} {...{ oncommand: copy }}>{reference}</code>
	<button
		type="button"
		class="nt-button nt-button--ghost"
		command="--copy"
		commandfor={id}
		onclick={() => { if (!('CommandEvent' in window)) void copy(); }}
	>Copy code</button>
	<span role="status">{feedback}</span>
</span>
