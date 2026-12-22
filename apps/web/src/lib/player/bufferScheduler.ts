const START_LEAD_SECONDS = 0.05;
const MAX_CROSSFADE_SECONDS = 5;

type SchedulerContext = Pick<BaseAudioContext, 'currentTime' | 'destination' | 'createBufferSource' | 'createGain'>;

interface ScheduledTrack {
	source: AudioBufferSourceNode;
	gain: GainNode;
	started: boolean;
}

export function createBufferScheduler(context: SchedulerContext) {
	const active = new Set<ScheduledTrack>();

	function release(track: ScheduledTrack): void {
		if (!active.delete(track)) return;
		track.source.onended = null;
		track.source.disconnect();
		track.gain.disconnect();
	}

	function prepare(buffer: AudioBuffer): ScheduledTrack {
		const source = context.createBufferSource();
		const gain = context.createGain();
		const track = { source, gain, started: false };
		active.add(track);
		source.onended = () => release(track);
		source.buffer = buffer;
		source.connect(gain);
		gain.connect(context.destination);
		return track;
	}

	function stop(): void {
		for (const track of active) {
			if (track.started) track.source.stop();
			release(track);
		}
	}

	return {
		play(firstBuffer: AudioBuffer, nextBuffer?: AudioBuffer, crossfadeSeconds = 0): void {
			stop();
			try {
				const first = prepare(firstBuffer);
				const next = nextBuffer && prepare(nextBuffer);
				const start = context.currentTime + START_LEAD_SECONDS;
				const end = start + firstBuffer.duration;
				let nextStart = end;
				if (next && nextBuffer) {
					const overlap = Number.isFinite(crossfadeSeconds) && crossfadeSeconds > 0
						? Math.min(crossfadeSeconds, MAX_CROSSFADE_SECONDS, firstBuffer.duration / 2, nextBuffer.duration / 2)
						: 0;
					nextStart -= overlap;
					if (nextStart < end) {
						first.gain.gain.setValueAtTime(1, nextStart);
						first.gain.gain.linearRampToValueAtTime(0, end);
						next.gain.gain.setValueAtTime(0, nextStart);
						next.gain.gain.linearRampToValueAtTime(1, end);
					}
				}
				first.source.start(start);
				first.started = true;
				if (next) {
					next.source.start(nextStart);
					next.started = true;
				}
			} catch (error) {
				stop();
				throw error;
			}
		},
		stop
	};
}
