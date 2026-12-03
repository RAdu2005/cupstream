import { act, fireEvent, render, screen } from '@testing-library/react';
import { vi } from 'vitest';
import type { Stream } from '@/api/types.gen';
import { Player } from './Player';

const stream: Stream = {
  id: 's1',
  user: { id: 'u1', handle: 'alice', displayName: 'Alice' },
  source: 'obs',
  state: 'live',
  startedAt: 1_800_000_000,
  viewers: 0,
  bitrate: 0,
  lossRatio: 0,
  lowQuality: 'none',
};

function renderPlayer() {
  const media = {} as MediaStream;
  const { container } = render(
    <Player
      stream={stream}
      session={{ status: 'ready', media, paused: { video: false, audio: false }, quality: 'source' }}
      muted={false}
      volume={1}
      paused={false}
      quality="auto"
      peer={() => undefined}
      onQuality={vi.fn()}
      onMute={vi.fn()}
      onVolume={vi.fn()}
      onPause={vi.fn()}
      onRetry={vi.fn()}
      onClose={vi.fn()}
    />,
  );
  const video = container.querySelector('video')!;
  fireEvent.playing(video);
  return { video, media };
}

test("leaving iOS's fullscreen player attaches the stream anew and plays it", async () => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
  const play = vi.spyOn(HTMLMediaElement.prototype, 'play').mockResolvedValue();
  const { video, media } = renderPlayer();
  const attached: unknown[] = [media];
  Object.defineProperty(video, 'srcObject', { get: () => attached.at(-1), set: (m) => attached.push(m) });
  const resume = () => screen.queryByRole('button', { name: 'Resume' });

  await act(async () => video.dispatchEvent(new Event('webkitendfullscreen')));
  expect(attached).toEqual([media, null, media]);
  expect(play).toHaveBeenCalledOnce();

  // iOS pauses it a moment later: it plays again, once.
  await act(async () => fireEvent.pause(video));
  expect(play).toHaveBeenCalledTimes(2);
  expect(resume()).not.toBeInTheDocument();
  fireEvent.pause(video);
  expect(resume()).toBeInTheDocument();
  fireEvent.playing(video);

  // A pause well after leaving is not iOS's.
  await act(async () => video.dispatchEvent(new Event('webkitendfullscreen')));
  act(() => vi.advanceTimersByTime(2000));
  fireEvent.pause(video);
  expect(play).toHaveBeenCalledTimes(3);
  expect(resume()).toBeInTheDocument();
});

test('a video the browser stopped on its own offers to resume', async () => {
  const play = vi.spyOn(HTMLMediaElement.prototype, 'play').mockResolvedValue();
  const { video } = renderPlayer();

  // E.g. paused from the lock screen.
  fireEvent.pause(video);
  fireEvent.click(screen.getByRole('button', { name: 'Resume' }));
  expect(play).toHaveBeenCalledOnce();
  fireEvent.playing(video);
  expect(screen.queryByRole('button', { name: 'Resume' })).not.toBeInTheDocument();

  // Or iOS refuses to play sound without a tap.
  play.mockRejectedValue(new DOMException('', 'NotAllowedError'));
  await act(async () => video.dispatchEvent(new Event('webkitendfullscreen')));
  expect(screen.getByRole('button', { name: 'Resume' })).toBeInTheDocument();
});
