<script lang="ts">
	import IconSvg from './IconSvg.svelte';
	import { ICON_PATHS, type IconName } from './icons.js';

	interface Props {
		name: IconName;
		label?: string;
		size?: number | string;
	}

	let { name, label, size }: Props = $props();
</script>

<IconSvg path={ICON_PATHS[name]} {label} {size} />
