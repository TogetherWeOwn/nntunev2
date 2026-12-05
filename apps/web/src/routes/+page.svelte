<script lang="ts">
	import Icon from '#lib/design/Icon.svelte';
	import LyricsRemovalNotice from '#lib/shell/LyricsRemovalNotice.svelte';
</script>

<svelte:head>
	<title>NNTune — your music, on your terms</title>
	<meta
		name="description"
		content="NNTune is invite-only. Log in to your account or register with an invite code."
	/>
</svelte:head>

<main class="nt-public-container nt-public-page nt-public-stack" data-testid="app-root">
	<section class="landing-hero nt-public-card" aria-labelledby="landing-title">
		<div class="landing-copy nt-public-stack">
			<h1 id="landing-title">NNTune</h1>
			<p>
				<strong>Your music, on your terms.</strong> NNTune is invite-only. You’ll need an invite code to register.
			</p>
			<div class="nt-public-actions">
				<a class="nt-button" href="/login">Log in</a>
				<a class="nt-button nt-button--ghost" href="/signup">Register <Icon name="arrow-right" size={18} /></a>
			</div>
		</div>
		<div class="landing-art" aria-hidden="true">
			<div class="landing-record"><Icon name="mark" size="32%" /></div>
		</div>
	</section>
	<section class="nt-public-card nt-public-stack" id="lyrics-terms" aria-labelledby="lyrics-terms-heading">
		<h2 id="lyrics-terms-heading">Lyrics terms</h2>
		<LyricsRemovalNotice />
		<p>Include the track title and artist so we can identify the lyrics. TWO Gaming LLC may remove the lyrics or block access to them.</p>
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
		color: var(--nt-accent);
		box-shadow: var(--nt-shadow);
	}
</style>
