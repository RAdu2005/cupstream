import { vi } from 'vitest';

/** Makes the browser's WebRTC decode these video codecs alone (e.g. "video/H264"). */
export function decodes(...mimeTypes: string[]) {
  vi.stubGlobal('RTCRtpReceiver', { getCapabilities: () => ({ codecs: mimeTypes.map((mimeType) => ({ mimeType })) }) });
}
