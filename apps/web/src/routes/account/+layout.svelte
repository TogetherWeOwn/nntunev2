<script lang="ts">
	import '#lib/design/page.css';
	import { page } from '$app/state';
	import type { LayoutProps } from './$types';

	let { children }: LayoutProps = $props();
</script>

<main class="nt-page" id="main-content">
	<nav class="nt-chips" aria-label="Account">
		<a
			class="nt-chip"
			href="/account/billing"
			aria-current={page.url.pathname === '/account/billing' ? 'page' : undefined}
		>Billing</a>
		<a
			class="nt-chip"
			href="/account/security"
			aria-current={page.url.pathname === '/account/security' ? 'page' : undefined}
		>Security</a>
		<a
			class="nt-chip"
			href="/account/invites"
			aria-current={page.url.pathname === '/account/invites' ? 'page' : undefined}
		>Invites</a>
	</nav>

	{@render children()}
</main>
