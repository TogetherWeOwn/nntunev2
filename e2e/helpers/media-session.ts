export interface MediaSessionSnapshot {
  title: string | null;
  artist: string | null;
  artworkSrcs: string[];
}

export interface ExpectedTrack {
  title: string;
  artist: string | null;
}

function normalizedArtist(value: string | null | undefined): string | null {
  return typeof value === 'string' && value.trim() !== '' ? value : null;
}

function isAbsoluteHttpsUrl(value: string): boolean {
  try {
    return new URL(value).protocol === 'https:';
  } catch {
    return false;
  }
}

export function mediaSessionFailure(
  snapshot: MediaSessionSnapshot | null,
  expected: ExpectedTrack,
): string | null {
  if (snapshot === null) {
    return (
      'Media Session metadata is missing during browser playback ' +
        '(navigator.mediaSession.metadata is null — the player never applied it, ' +
        'or a MediaMetadata construction failure cleared it)'
    );
  }
  if (snapshot.title !== expected.title) {
    return 'Media Session title does not match the playing ingested track';
  }
  if (normalizedArtist(snapshot.artist) !== normalizedArtist(expected.artist)) {
    return 'Media Session artist does not match the playing ingested track';
  }
  if (snapshot.artworkSrcs.length === 0) {
    return 'Media Session artwork is empty for the playing track (expected the shared placeholder fallback)';
  }
  const malformed = snapshot.artworkSrcs.filter((src) => !isAbsoluteHttpsUrl(src)).length;
  if (malformed > 0) {
    return (
      `Media Session artwork has ${malformed} non-absolute-https src(s) ` +
        `of ${snapshot.artworkSrcs.length} (artwork-malformed regression)`
    );
  }
  return null;
}
