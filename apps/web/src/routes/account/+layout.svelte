<script lang="ts">
	import '#lib/design/signed-in.css';
	import { page } from '$app/state';
	import type { LayoutProps } from './$types';

	let { children }: LayoutProps = $props();
</script>

<div class="nt-workbench-page nt-signed-page nt-signed-page--compact">
	<nav class="nt-signed-tabs" aria-label="Account">
		<a
			href="/account/billing"
			aria-current={page.url.pathname === '/account/billing' ? 'page' : undefined}
		>Billing</a>
		<a
			href="/account/security"
			aria-current={page.url.pathname === '/account/security' ? 'page' : undefined}
		>Security</a>
		<a
			href="/account/invites"
			aria-current={page.url.pathname === '/account/invites' ? 'page' : undefined}
		>Invites</a>
	</nav>

	{@render children()}
</div>

<style>
	nav {
		display: flex;
		gap: var(--nt-space-3);
		margin-bottom: var(--nt-space-4);
	}
</style>
