import { expect, it, vi } from 'vitest';
import { notifyLocalAuthTransition } from '../auth-transition.js';
import type { ListenEvent } from './observeListenEvents.js';
import { createPlayerListenHistory } from './playerListenHistory.js';

const playingAudio = () => Object.assign(new EventTarget(), {
	paused: false, seeking: false, ended: false, error: null
}) as unknown as HTMLAudioElement;

function recordingHistory() {
	const scope = { send: vi.fn<(event: ListenEvent) => void>(), close: vi.fn(), dispose: vi.fn() };
	const history = createPlayerListenHistory(scope, new EventTarget() as Window);
	return { history, scope };
}

it('does not restart a consumed grant on the same or a replacement element', () => {
	const audio = playingAudio();
	const { history, scope } = recordingHistory();
	const first = 'A'.repeat(22);
	let grant = first;
	const playAndFinish = (element: EventTarget) => {
		element.dispatchEvent(new Event('playing'));
		element.dispatchEvent(new Event('emptied'));
	};
	try {
		const detach = history.attach(audio, 'track', () => grant);
		for (grant of [first, `${first.slice(1)}Q`, first]) playAndFinish(audio);
		const beforeDetach = scope.send.mock.calls.map(([body]) => body.event);
		detach();
		const replacement = playingAudio();
		history.attach(replacement, 'track', () => grant);
		playAndFinish(replacement);
		const expected = ['start', 'skip', 'start', 'skip'];
		expect([beforeDetach, scope.send.mock.calls.map(([body]) => body.event)]).toEqual([expected, expected]);
	} finally {
		history.resetAtAuthBoundary();
	}
});

it('allows only a fresh grant on a replacement while the original listen is active', () => {
	const { history, scope } = recordingHistory();
	const original = playingAudio();
	const replacement = playingAudio();
	const first = 'A'.repeat(22);
	let grant = first;
	try {
		history.attach(original, 'track', () => first);
		original.dispatchEvent(new Event('playing'));
		history.attach(replacement, 'track', () => grant);
		for (grant of [first, 'A'.repeat(21) + 'Q']) {
			replacement.dispatchEvent(new Event('playing'));
			replacement.dispatchEvent(new Event('emptied'));
		}
		original.dispatchEvent(new Event('emptied'));

		const events = scope.send.mock.calls.map(([body]) => [body.event, body.playback_id]);
		const originalId = '00000000-0000-0000-0000-000000000000';
		const freshId = '00000000-0000-0000-0000-000000000001';
		expect(events).toEqual([
			['start', originalId], ['start', freshId], ['skip', freshId], ['skip', originalId]
		]);
	} finally {
		history.resetAtAuthBoundary();
	}
});

it('keeps auth cancellation armed throughout a terminal drain', async () => {
	const audio = playingAudio();
	const lifecycle = new EventTarget() as Window;
	const { promise, resolve } = Promise.withResolvers<void>();
	const scope = { send: vi.fn(), close: vi.fn(() => promise), dispose: vi.fn(resolve) };
	const history = createPlayerListenHistory(scope, lifecycle);

	try {
		history.attach(audio, 'track', () => 'A'.repeat(22));
		audio.dispatchEvent(new Event('playing'));
		history.dispose();
		expect(scope.send.mock.calls.map(([body]) => body.event)).toEqual(['start', 'skip']);
		expect(scope.close).toHaveBeenCalledOnce();
		notifyLocalAuthTransition();
		expect(scope.dispose).toHaveBeenCalledOnce();
		await promise;
		notifyLocalAuthTransition();
		expect(scope.dispose).toHaveBeenCalledOnce();
	} finally {
		history.resetAtAuthBoundary();
	}
});
