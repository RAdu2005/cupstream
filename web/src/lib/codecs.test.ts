import { decodes } from '@/test/decodes';
import { canDecode, unplayableMessage } from './codecs';

test('asks the browser about codecs that not every browser decodes', () => {
  // Without the API, the server's answer decides.
  expect(canDecode('av1')).toBe(true);
  decodes('video/VP8', 'video/H264', 'video/rtx');
  expect(canDecode('av1')).toBe(false);
  expect(canDecode('vp9')).toBe(false);
  expect(canDecode('h264')).toBe(true);
  expect(canDecode(undefined)).toBe(true);
  decodes('video/H264', 'video/AV1');
  expect(canDecode('av1')).toBe(true);
});

test('names the codec and the streamer', () => {
  expect(unplayableMessage('av1', 'Alice')).toBe(
    'This stream is in AV1, which this browser cannot play. Ask Alice to switch to H.264 or turn on the low-quality version.',
  );
  expect(unplayableMessage(undefined, 'Alice')).toMatch(/^This browser cannot play the video of this stream\. Ask Alice/);
  // H.264 that this browser failed to decode (e.g. its profile): no other codec to suggest.
  expect(unplayableMessage('h264', 'Alice')).toBe(
    'This browser cannot play the video of this stream. Ask Alice to turn on the low-quality version.',
  );
});
