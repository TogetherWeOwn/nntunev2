<script lang="ts">
	import IconSvg from './IconSvg.svelte';
	import { SHELL_ICON_PATHS } from './shell-icons.js';

	let { name, size }: { name: keyof typeof SHELL_ICON_PATHS; size?: number | string } = $props();
</script>

<IconSvg path={SHELL_ICON_PATHS[name]} {size} />
