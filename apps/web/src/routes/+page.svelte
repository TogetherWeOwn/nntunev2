<script lang="ts">
	import Icon from '#lib/design/Icon.svelte';
</script>

<svelte:head>
	<title>NNTune — your music, on your terms</title>
	<meta
		name="description"
		content="NNTune: search, streaming, library management and offline caching are not wired yet. Sign up to choose an account plan."
	/>
</svelte:head>

<main class="nt-public-container nt-public-page" data-testid="app-root">
	<section class="landing-hero nt-public-card" aria-labelledby="landing-title">
		<div class="landing-copy nt-public-stack">
			<h1 id="landing-title">NNTune</h1>
			<p>
				<strong>Your music, on your terms.</strong> Search, streaming, library management and offline caching are
				not wired yet. Sign up to choose an account plan.
			</p>
			<div class="nt-public-actions">
				<a class="nt-button" href="/signup">Get started <Icon name="arrow-right" size={18} /></a>
				<a class="nt-button nt-button--ghost" href="/pricing">See plans</a>
			</div>
		</div>
		<div class="landing-art" aria-hidden="true">
			<div class="landing-record">
				<span><Icon name="mark" size="54%" /></span>
			</div>
		</div>
	</section>
</main>

<style>
	.landing-hero {
		display: grid;
		grid-template-columns: repeat(auto-fit, minmax(min(100%, 22rem), 1fr));
		padding: 0;
		border-radius: 1rem;
	}

	.landing-copy {
		align-content: center;
		padding: clamp(1.5rem, 5vw, 4rem);
		gap: var(--nt-space-4);
	}

	.landing-copy h1 {
		font-size: clamp(2.5rem, 1.4rem + 4vw, 5.25rem);
		letter-spacing: -.062em;
	}

	.landing-copy strong {
		display: block;
		margin-block-end: var(--nt-space-2);
		color: var(--nt-fg);
		font-size: var(--nt-text-xl);
	}

	.landing-art {
		display: grid;
		place-items: center;
		min-block-size: clamp(12rem, 32vw, 25rem);
		padding: var(--nt-space-4);
		border-radius: inherit;
		background: radial-gradient(ellipse at 75% 15%, var(--nt-accent-tint), transparent 70%), var(--nt-surface-pane);
	}

	.landing-record {
		display: grid;
		place-items: center;
		inline-size: clamp(9rem, 22vw, 17rem);
		aspect-ratio: 1;
		border: 1px solid var(--nt-border);
		border-radius: 50%;
		background: repeating-radial-gradient(circle, transparent 0 7px, var(--nt-border) 8px 9px), var(--nt-bg-raised);
		box-shadow: var(--nt-shadow);
	}

	.landing-record span {
		display: grid;
		place-items: center;
		inline-size: 41%;
		aspect-ratio: 1;
		border-radius: 50%;
		background: var(--nt-accent);
		color: var(--nt-accent-fg);
	}
</style>
