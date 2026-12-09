<script lang="ts">
	import type { ArtistAbout } from '#lib/catalogue/client.js';

	let { about }: { about: ArtistAbout } = $props();
	const headingId = $props.id();

	const region = (code: string) => {
		try { return new Intl.DisplayNames(undefined, { type: 'region' }).of(code) ?? code; } catch { return code; }
	};
	const active = $derived(about.life_span && `${about.life_span.begin ?? '?'} – ${about.life_span.end ?? (about.life_span.ended ? '?' : 'present')}`);
	const facts = $derived([
		['Type', about.type], ['From', about.country && region(about.country)], ['Area', about.area],
		['Active', active], ['Also known as', about.aliases.join(', ') || null]
	].filter((fact): fact is [string, string] => !!fact[1]));
	const text = (link: ArtistAbout['links'][number]) =>
		about.links.filter((other) => other.label === link.label).length > 1 ? `${link.label} (${new URL(link.url).host})` : link.label;
</script>

{#if facts.length || about.links.length}
	<section class="about" aria-labelledby={headingId}>
		<h2 id={headingId}>About</h2>
		<dl>
			{#each facts as [name, value] (name)}<div><dt>{name}</dt><dd>{value}</dd></div>{/each}
		</dl>
		{#if about.links.length}
			<ul>
				{#each about.links as link (link.url)}
					<li><a href={link.url} target="_blank" rel="noopener noreferrer">{text(link)}</a></li>
				{/each}
			</ul>
		{/if}
	</section>
{/if}

<style>
	.about { display: grid; gap: var(--nt-space-px-12); max-inline-size: 40rem; padding: var(--nt-space-px-24); border-radius: var(--nt-radius-pane); background: var(--nt-surface-tint); }
	h2 { margin: 0; font-size: var(--nt-text-2xl); font-weight: var(--nt-weight-strong); }
	dl { display: grid; gap: var(--nt-space-px-8); margin: 0; }
	dl div { display: grid; grid-template-columns: 8rem 1fr; gap: var(--nt-space-px-12); }
	dt { color: var(--nt-fg-muted); font-size: var(--nt-text-sm); }
	dd { margin: 0; overflow-wrap: anywhere; }
	ul { display: flex; flex-wrap: wrap; gap: var(--nt-space-px-8); margin: 0; padding: 0; list-style: none; }
	a { display: inline-block; padding: var(--nt-space-px-4) var(--nt-space-px-12); border: 1px solid var(--nt-fg-muted); border-radius: var(--nt-radius-pill); color: var(--nt-fg); font-size: var(--nt-text-sm); font-weight: var(--nt-weight-strong); text-decoration: none; }
	a:hover { border-color: var(--nt-fg); }
</style>
