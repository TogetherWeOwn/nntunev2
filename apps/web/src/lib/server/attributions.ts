import type { AttributionInventory } from '../attributions/contract.js';

export const internalAttributionInventory = {
	schemaVersion: 1,
	entries: [{
		id: 'lrclib',
		name: 'LRCLIB',
		kind: 'data',
		status: 'active',
		license: 'community-submitted; no lyrics licence held',
		sourceUrl: 'https://lrclib.net/',
		licenseUrl: 'https://lrclib.net/docs',
		notice: 'Internal provenance record. The owner directed on 2026-12-04 at 23:28 UTC that no provider credit appear to members.',
		obligations: 'Follow the lyrics takedown procedure in docs/ops.md.',
		evidence: ['docs/attributions.md', 'docs/adr/0012-compliant-youtube-video-and-brainz-data.md']
	}]
} satisfies AttributionInventory;
