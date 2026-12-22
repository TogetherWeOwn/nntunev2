import { describe, expect, it } from 'vitest';
import { render } from 'svelte/server';
import LevelingToggle from './LevelingToggle.svelte';

function toggleText(enabled: boolean): string {
	const body = render(LevelingToggle, { props: { enabled } }).body;
	return body
		.replace(/<[^>]*>/g, ' ')
		.replace(/\s+/g, ' ')
		.trim();
}

describe('LevelingToggle accessible contract', () => {
	it('shows the on/off state as visible text', () => {
		expect(toggleText(true)).toContain('Loudness leveling: On');
		expect(toggleText(false)).toContain('Loudness leveling: Off');
	});
});
