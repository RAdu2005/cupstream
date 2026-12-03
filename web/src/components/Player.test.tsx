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
  const play = vi.spyOn(HTMLMediaElement.prototype, 'play').mockResolvedValue();
  const { video, media } = renderPlayer();
  const attached: unknown[] = [media];
  Object.defineProperty(video, 'srcObject', { get: () => attached.at(-1), set: (m) => attached.push(m) });

  await act(async () => video.dispatchEvent(new Event('webkitendfullscreen')));
  expect(attached).toEqual([media, null, media]);
  expect(play).toHaveBeenCalledOnce();
  expect(screen.queryByRole('button', { name: 'Resume' })).not.toBeInTheDocument();
});

test('a video the browser stopped on its own offers to resume', async () => {
  const play = vi.spyOn(HTMLMediaElement.prototype, 'play').mockRejectedValue(new DOMException('', 'NotAllowedError'));
  const { video } = renderPlayer();

  // iOS refuses to play sound without a tap.
  await act(async () => video.dispatchEvent(new Event('webkitendfullscreen')));
  fireEvent.click(screen.getByRole('button', { name: 'Resume' }));
  expect(play).toHaveBeenCalledTimes(2);
  fireEvent.playing(video);
  expect(screen.queryByRole('button', { name: 'Resume' })).not.toBeInTheDocument();

  // Or pauses the video, e.g. from the lock screen.
  fireEvent.pause(video);
  expect(screen.getByRole('button', { name: 'Resume' })).toBeInTheDocument();
});
