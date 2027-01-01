<script lang="ts">
	import { page } from '$app/state';
	import { signInHref } from '../return-path.js';

	const href = $derived(signInHref(page.url));
</script>

<a {href}>Sign in</a>{href === '/login' ? '.' : ' and we will bring you back.'}
