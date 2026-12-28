"""A tiny synthetic MusicBrainz-shaped catalogue for PR preview sites.

Everything here is invented: no MusicBrainz rows, no real artists. It exists so
a signed-in check on a preview has artists with several release groups and
editions to browse. Ids are derived from a fixed namespace, so they never
change between deploys and the docs can name them.
"""

import uuid

NAMESPACE = uuid.UUID('6a1b0b1e-5e7a-4c1d-8b1a-0f1e7e5a0001')

ARTISTS = {
    'quartet': ('Preview Quartet', 'Group'),
    'duo': ('Sample Duo', 'Group'),
    'tones': ('Preview Tones', 'Group'),
}
# (artist, group key, title, type, [(release key, year, [recording keys], title suffix)]). Releases that
# share a recording list and year are one pressing; any other difference is a separate edition.
# The deluxe edition alone has a barcode, so the discography keeps it apart from the original.
DELUXE_RELEASE = 'first-light-deluxe'
FAKE_BARCODE = '00000000000042'
GROUPS = [
    # An album with regional pressings in its original year and a deluxe edition. Track search (0081) reads
    # only groups with five or more releases, so keep at least that many. A new release id must sort after
    # the first three and second-tide-1, or pages and requests would start picking it.
    ('quartet', 'first-light', 'First Light', 'Album', [
        ('first-light-1', 2019, ['dawn', 'ember', 'harbour'], ''),
        ('first-light-1-eu', 2019, ['dawn', 'ember', 'harbour'], ''),
        (DELUXE_RELEASE, 2021, ['dawn', 'ember', 'harbour', 'dawn-demo'], ' (Deluxe Edition)'),
        ('first-light-1-ec', 2019, ['dawn', 'ember', 'harbour'], ''),
        ('first-light-1-pa', 2019, ['dawn', 'ember', 'harbour'], ''),
    ]),
    ('quartet', 'second-tide', 'Second Tide', 'Album', [
        ('second-tide-1', 2022, ['low-tide', 'high-tide', 'slack-water', 'dawn'], ''),
    ]),
    ('quartet', 'low-tide-single', 'Low Tide', 'Single', [
        ('low-tide-single-1', 2023, ['low-tide', 'low-tide-edit'], ''),
    ]),
    ('quartet', 'harbour-lights', 'Harbour Lights', 'EP', [
        ('harbour-lights-1', 2024, ['harbour', 'lamp', 'mooring'], ''),
    ]),
    ('duo', 'paper-boats', 'Paper Boats', 'Album', [
        ('paper-boats-1', 2020, ['paper-boat', 'creek', 'delta'], ''),
        ('paper-boats-remaster', 2023, ['paper-boat', 'creek', 'delta'], ' (2023 Remaster)'),
    ]),
    ('duo', 'small-hours', 'Small Hours', 'EP', [
        ('small-hours-1', 2021, ['creek', 'night-shift'], ''),
    ]),
    # The only songs that play (site_playback.py). Five pressings, so that track search finds them too.
    ('tones', 'test-tones', 'Test Tones', 'EP', [
        (f'test-tones-{n}', 2024, ['tone-a', 'tone-b'], '') for n in range(1, 6)
    ]),
]
DURATIONS_MS = {'tone-a': 14000, 'tone-b': 14000}


def mbid(*parts):
    return str(uuid.uuid5(NAMESPACE, ':'.join(parts)))


def artist_mbid(key):
    return mbid('artist', key)


def edition_ids(group):
    """The release ids of a group. Pages settle a tie on the first."""
    [editions] = [editions for _, key, _, _, editions in GROUPS if key == group]
    return sorted(mbid('release', edition) for edition, *_ in editions)


def duration_ms(recording):
    return DURATIONS_MS.get(recording, 180000)


def title(key):
    return key.replace('-', ' ').title()


def catalogue_sql():
    """The seed as one transaction body for the mb_* mirror tables; replaying it changes nothing."""
    out = []
    for key, (name, kind) in ARTISTS.items():
        out.append(f"INSERT INTO mb_artist (mbid, name, sort_name, type) VALUES "
                   f"('{artist_mbid(key)}', '{name}', '{name}', '{kind}') ON CONFLICT DO NOTHING;")
    recordings = {}
    for artist, group, name, kind, editions in GROUPS:
        out.append(f"INSERT INTO mb_release_group (mbid, name, artist_mbid, \"type\") VALUES "
                   f"('{mbid('group', group)}', '{name}', '{artist_mbid(artist)}', '{kind}') ON CONFLICT DO NOTHING;")
        for edition, year, tracks, suffix in editions:
            out.append(f"INSERT INTO mb_release (mbid, artist_mbid, title, release_type, year, release_group_mbid) VALUES "
                       f"('{mbid('release', edition)}', '{artist_mbid(artist)}', '{name}{suffix}', '{kind}', {year}, "
                       f"'{mbid('group', group)}') ON CONFLICT DO NOTHING;")
            for recording in tracks:
                recordings.setdefault(recording, mbid('release', edition))
    for recording, release in recordings.items():
        out.append(f"INSERT INTO mb_recording (mbid, release_mbid, title, duration_ms) VALUES "
                   f"('{mbid('recording', recording)}', '{release}', '{title(recording)}', {duration_ms(recording)}) ON CONFLICT DO NOTHING;")
    for _, _, _, _, editions in GROUPS:
        for edition, _, tracks, _ in editions:
            for position, recording in enumerate(tracks, start=1):
                out.append(f"INSERT INTO mb_track (release_mbid, recording_mbid, medium_no, track_no) VALUES "
                           f"('{mbid('release', edition)}', '{mbid('recording', recording)}', 1, {position}) ON CONFLICT DO NOTHING;")
    # Barcodes tell editions apart in the discography. Fake and unplayable by design: no real GTIN.
    out.append(f"INSERT INTO mb_release_barcode (release_mbid, barcode) VALUES "
               f"('{mbid('release', DELUXE_RELEASE)}', '{FAKE_BARCODE}') ON CONFLICT DO NOTHING;")
    # Search reads these views, which migrations leave unpopulated. Not mb_refresh_search(): on a reused
    # site it refreshes CONCURRENTLY, which needs TEMPORARY, and the site's role has none.
    out.extend(f'REFRESH MATERIALIZED VIEW public.mb_search_{kind};' for kind in ('artist', 'album', 'track'))
    return '\n'.join(out) + '\n'
