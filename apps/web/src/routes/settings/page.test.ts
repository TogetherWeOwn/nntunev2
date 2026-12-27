import { render } from 'svelte/server';
import { describe, expect, it } from 'vitest';

import Settings from './+page.svelte';
import {
	activeAttributions,
	attributionInventory,
	plannedAttributions,
	validateAttributionInventory
} from '#lib/attributions/index.js';
import { APP_VERSION } from '#lib/version.js';

function body(): string {
	return render(Settings).body;
}

function head(): string {
	return render(Settings).head;
}

function aboutSection(html: string): string {
	const start = html.indexOf('id="about-nntune"');
	expect(start).toBeGreaterThan(-1);
	return html.slice(start);
}

function visibleAbout(html: string): string {
	return aboutSection(html).replace(
		/<script type="application\/json" id="nntune-attribution-inventory">[\s\S]*?<\/script>/,
		''
	);
}

function attributionIds(html: string): string[] {
	const about = aboutSection(html);
	return [...about.matchAll(/data-attribution-id="([^"]+)"/g)].map((match) => match[1] as string);
}

describe('settings About NNTune (licences/about)', () => {

	it('renders active notices with source and licence links, never copying a banned brand', () => {
		const about = aboutSection(body());
		const visible = visibleAbout(body());
		for (const entry of activeAttributions) {
			expect(about, entry.id).toContain(`data-attribution-id="${entry.id}" data-status="active"`);
			expect(about, entry.id).toContain(entry.name);
			expect(about, entry.id).toContain(entry.notice);
			expect(about, entry.id).toContain(`href="${entry.sourceUrl}"`);
			expect(about, entry.id).toContain(`>Source — ${entry.name}</a>`);
			if (entry.id === 'figtree') {
				expect(about).not.toContain(`href="${entry.licenseUrl}"`);
			} else {
				expect(about, entry.id).toContain(`href="${entry.licenseUrl}"`);
				expect(about, entry.id).toContain(`>MIT License — ${entry.name}</a>`);
			}
			expect(visible, entry.id).not.toContain(entry.obligations);
		}
		expect(visible).not.toContain('Planned sources');
		expect(visible).not.toContain('Retain the upstream copyright');
		expect(visible).not.toContain('This summary does not replace the licence');
		expect(about).not.toContain('Lucide');
		expect(about).toContain('NNTune uses original inline SVG stencils');
		expect(about).toContain(
			'NNTune is open source under the <a href="https://github.com/TogetherWeOwn/nntunev2/blob/main/LICENSE">MIT License</a>.'
		);
		expect(about).toContain(
			'Typeface: Figtree, SIL <a href="/fonts/OFL.txt">Open Font License</a> 1.1.'
		);
	});

	it('omits planned sources from the visible page entirely, keeping them in provenance only', () => {
		const visible = visibleAbout(body());
		expect(attributionIds(body())).toEqual(
			activeAttributions
				.filter((entry) => entry.kind !== 'data' && entry.kind !== 'artwork')
				.map((entry) => entry.id)
		);
		for (const entry of plannedAttributions) {
			expect(visible, entry.id).not.toContain(`data-attribution-id="${entry.id}"`);
			expect(visible, entry.id).not.toContain(entry.name);
			expect(visible, entry.id).not.toContain(entry.notice);
		}
		expect(visible).not.toContain('third-party-rights');
		expect(visible).not.toContain('not-assessed');
		expect(visible).not.toContain('settings-about-sources-heading');
		expect(
			plannedAttributions.every(
				(entry) => entry.status === 'planned' && (entry.kind === 'data' || entry.kind === 'artwork')
			)
		).toBe(true);
	});

	it('embeds the machine-readable inventory verbatim alongside the lists', () => {
		const html = body();
		const inventoryScript = /id="nntune-attribution-inventory">([\s\S]*?)<\/script>/;
		const match = html.match(inventoryScript);
		expect(match, 'provenance script present').not.toBeNull();
		const payload = (match as RegExpMatchArray)[1] as string;
		expect(payload.startsWith('{"'), `payload prefix: ${JSON.stringify(payload.slice(0, 80))}`).toBe(
			true
		);
		// Verbatim means no HTML escaping: JSON quotes must not arrive as
		// &quot; (Svelte escapes interpolations inside <script> elements).
		expect(payload).not.toContain('&quot;');
		const parsed = JSON.parse(payload) as typeof attributionInventory;
		expect(validateAttributionInventory(parsed)).toEqual([]);
		expect(parsed).toEqual(attributionInventory);
		expect(html.toLowerCase()).not.toContain('lrclib');
		expect(parsed.entries.filter((entry) => entry.status === 'planned').map((entry) => entry.id))
			.toEqual(plannedAttributions.map((entry) => entry.id));
		expect(attributionIds(body()).sort()).toEqual(
			parsed.entries.filter((entry) => entry.status === 'active').map((entry) => entry.id).sort()
		);
		for (const entry of parsed.entries) {
			expect(payload, entry.id).toContain(entry.obligations);
		}
		expect(visibleAbout(body())).not.toContain('Retain the upstream copyright');
		expect(head()).toContain('nntune:attributions:schema');

		const [entry] = plannedAttributions;
		expect.assert(entry);
		const originalNotice = entry.notice;
		try {
			entry.notice = 'Preserve the attribution before the closing </script> tag.';
			const expected = structuredClone(attributionInventory);
			const embedded = body().match(inventoryScript)?.[1];
			expect.assert(embedded);
			expect(JSON.parse(embedded)).toEqual(expected);
		} finally {
			entry.notice = originalNotice;
		}
	});
});

describe('settings Catalogue', () => {
	it('puts the show-unavailable switch, labelled and described, before Your Library', () => {
		const html = body();
		const row = html.slice(html.indexOf('id="settings-catalogue-heading"'), html.indexOf('id="settings-library-heading"'));
		expect(row).toMatch(/<label for="show-unavailable"[^>]*>Show songs we don’t have yet<\/label>/);
		expect(row).toMatch(/<button[^>]*role="switch"[^>]*aria-checked="true"[^>]*aria-labelledby="show-unavailable-label"[^>]*aria-describedby="show-unavailable-hint"/);
		expect(row).toContain('Songs we don’t have stay hidden, with no Request buttons.');
	});
});
