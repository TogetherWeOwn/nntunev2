# ADR 0016: MusicBrainz Live Data Feed for private personal use

- **Status:** Accepted for Rank 164 Phase 2, 2026-12-01.
- **Amends:** The hourly-feed and token exclusions in [ADR 0007](0007-mb-mirror.md)
  and [ADR 0012 §5](0012-compliant-youtube-video-and-brainz-data.md#5-metabrainz-licence-correction--free-cc0-only-owner-decision-2026-11-03).

NNTune is a private, invite-only service for non-commercial personal use.
The lead recorded approval to use the provisioned free non-commercial
MetaBrainz token for that service under the [MusicBrainz Live Data Feed
terms](https://musicbrainz.org/doc/Live_Data_Feed). Replication packets are
CC BY-NC-SA 3.0. Filtering a packet to core tables does not change the
packet's licence. Musical catalogue attribution remains with MusicBrainz.

The hourly job may replay signed packets in sequence from the verified
Rank 157 baseline. It admits only the 37 source tables in that import
and publishes changes to the existing ten curated tables. The exclusion of
tags, genre associations, ratings, annotations and other supplementary data
continues. Cover-art and YouTube policies are unchanged.

A paid commercial MetaBrainz plan covering the feed is required **before
NNTune accepts any paying customers**, including the Rank 161 track-request
system. The Chief of Staff owns the follow-up. If commercial coverage is
unavailable at that point, use a mirror rebuilt from CC0 exports before
offering it commercially.

The CC0 export-diff path remains available as a fallback. Deployment of the
mirror reader and Hyperdrive binding retains its separate staging gate.
