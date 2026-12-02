import type { Stream } from '@/api/types.gen';

export type VideoCodec = NonNullable<Stream['videoCodec']>;

/** The names people know codecs by. */
export const CODEC_LABELS: Record<VideoCodec, string> = { h264: 'H.264', vp8: 'VP8', vp9: 'VP9', av1: 'AV1' };

/**
 * Whether this browser can decode a video codec over WebRTC. Every WebRTC
 * browser decodes H.264 and VP8; others are asked. Without the API, or for
 * an unknown codec, the answer is yes: the server refuses what the browser's
 * offer lacks anyway.
 */
export function canDecode(codec: VideoCodec | undefined): boolean {
  if (!codec || codec === 'h264' || codec === 'vp8') return true;
  const caps = globalThis.RTCRtpReceiver?.getCapabilities?.('video');
  if (!caps) return true;
  const mime = `video/${codec}`.toLowerCase();
  return caps.codecs.some((c) => c.mimeType.toLowerCase() === mime);
}

/** The message shown when a stream's video cannot play here and it has no low-quality version. */
export function unplayableMessage(codec: VideoCodec | undefined, streamer: string) {
  const what = codec
    ? `This stream is in ${CODEC_LABELS[codec]}, which this browser cannot play.`
    : 'This browser cannot play the video of this stream.';
  return `${what} Ask ${streamer} to switch to H.264 or turn on the low-quality version.`;
}
