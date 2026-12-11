export interface PlaybackEvidence {
  sawPlaying: boolean;
  maxCurrentTime: number;
  paused: boolean;
  ended: boolean;
  currentTime: number;
  duration: number;
  readyState: number;
  errorCode: number | null;
  hasSource: boolean;
}

type AudioWithPlaybackRecorder = HTMLAudioElement & {
  __nnPlayback?: { source: string; sawPlaying: boolean; maxCurrentTime: number };
};

export function observePlayback(element: Element, mode: 'arm' | 'reset' | 'sample'): PlaybackEvidence {
  const player = element as AudioWithPlaybackRecorder;
  // currentSrc can still describe the
  // outgoing media while the browser is selecting the newly assigned src.
  const readSource = () => player.currentSrc === player.src ? player.currentSrc : '';
  const reset = (source: string) => {
    const recorder = { source, sawPlaying: false, maxCurrentTime: 0 };
    player.__nnPlayback = recorder;
    return recorder;
  };
  const forSource = (source: string) =>
    player.__nnPlayback?.source === source ? player.__nnPlayback : reset(source);

  const source = readSource();
  let recorder = player.__nnPlayback;
  if (!recorder && mode !== 'sample') {
    const record = (event: Event) => {
      const source = readSource();
      const recorder = forSource(source);
      if (!source) return;
      recorder.sawPlaying ||= event.type === 'playing';
      recorder.maxCurrentTime = Math.max(recorder.maxCurrentTime, player.currentTime || 0);
    };
    player.addEventListener('playing', record);
    player.addEventListener('timeupdate', record);
    player.addEventListener('emptied', () => reset(''));
    recorder = reset(source);
  } else if (recorder && (mode === 'reset' || recorder.source !== source)) {
    recorder = reset(source);
  }

  if (mode === 'arm' && recorder && source) {
    recorder.sawPlaying ||= !player.paused && !player.ended && player.readyState >= 2;
    recorder.maxCurrentTime = Math.max(recorder.maxCurrentTime, player.currentTime || 0);
  }
  return {
    sawPlaying: recorder?.sawPlaying ?? false,
    maxCurrentTime: source ? Math.max(recorder?.maxCurrentTime ?? 0, player.currentTime || 0) : 0,
    paused: player.paused,
    ended: player.ended,
    currentTime: player.currentTime,
    duration: player.duration,
    readyState: player.readyState,
    errorCode: player.error?.code ?? null,
    hasSource: Boolean(source),
  };
}

export function playbackFailure(evidence: PlaybackEvidence, baselineTime: number): string | null {
  if (evidence.errorCode !== null) {
    return `audio element reported media error ${evidence.errorCode}`;
  }
  if (!evidence.hasSource) {
    return 'audio element has no source (the synthetic track was never loaded into the player)';
  }
  if (!Number.isFinite(evidence.duration) || evidence.duration <= 0) {
    return `audio duration is not a positive finite number (duration=${evidence.duration}) — metadata never decoded`;
  }
  const playing = evidence.sawPlaying || (!evidence.paused && !evidence.ended);
  if (!playing || (!evidence.sawPlaying && evidence.readyState < 2)) {
    return (
      `audio element is not playing (paused=${evidence.paused}, ended=${evidence.ended}, ` +
      `sawPlaying=${evidence.sawPlaying}, readyState=${evidence.readyState})`
    );
  }
  if (!Number.isFinite(evidence.maxCurrentTime) || !Number.isFinite(evidence.currentTime)) {
    return `audio position is not finite (currentTime=${evidence.currentTime}, maxCurrentTime=${evidence.maxCurrentTime})`;
  }
  if (!(evidence.maxCurrentTime > baselineTime)) {
    return (
      `audio position did not advance past the pre-gesture baseline ` +
      `(maxCurrentTime=${evidence.maxCurrentTime}, baseline=${baselineTime})`
    );
  }
  return null;
}
