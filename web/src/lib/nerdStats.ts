/**
 * Stats for nerds: what one playing session's WebRTC statistics say about
 * its video, audio and connection. Read once a second while the panel is
 * open; rates come from two readings.
 */

/** How often the panel reads the statistics. */
export const NERD_STATS_INTERVAL_MS = 1000;

type Stat = Record<string, unknown> & { type: string; id: string };

export type Track = {
  /** E.g. "VP9 (98)": the codec and its RTP payload type. */
  codec?: string;
  /** Audio only, e.g. "48 kHz, 2 ch". */
  format?: string;
  bytes: number;
  packets: number;
  lost: number;
  jitterMs?: number;
  /** The average time media waits in the jitter buffer before playing. */
  bufferMs?: number;
  nacks: number;
};

export type VideoTrack = Track & {
  width?: number;
  height?: number;
  fps?: number;
  decoded: number;
  dropped: number;
  keyFrames: number;
  freezes: number;
  freezeSeconds: number;
  /** The average time to decode a frame. */
  decodeMs?: number;
  /** E.g. "libvpx", "FFmpeg", "ExternalDecoder (VaapiVideoDecoder)" (Chrome only). */
  decoder?: string;
  /** Whether the decoder is power efficient, i.e. in hardware (Chrome only). */
  hardware?: boolean;
  plis: number;
  firs: number;
};

export type AudioTrack = Track & {
  /** Share of the samples played that were made up to hide lost or late packets. */
  concealed?: number;
};

export type Sample = {
  at: number; // ms
  video?: VideoTrack;
  audio?: AudioTrack;
  rttMs?: number;
  /** E.g. "UDP, host": the transport and the kind of the viewer's candidate in use. */
  route?: string;
  /** The browser's estimate of the download bandwidth, in bits per second, when it gives one. */
  availableBps?: number;
};

const num = (v: unknown) => (typeof v === 'number' && Number.isFinite(v) ? v : undefined);
const count = (v: unknown) => Math.max(0, num(v) ?? 0);
const str = (v: unknown) => (typeof v === 'string' && v ? v : undefined);
const avgMs = (total: unknown, n: unknown) => {
  const t = num(total);
  const c = num(n);
  return t !== undefined && c ? (t / c) * 1000 : undefined;
};

function codecName(codec: Stat | undefined) {
  const mime = str(codec?.mimeType);
  if (!mime) return undefined;
  const name = mime.split('/')[1] ?? mime;
  const pt = num(codec?.payloadType);
  return pt === undefined ? name : `${name} (${pt})`;
}

function track(s: Stat, codec: Stat | undefined): Track {
  return {
    codec: codecName(codec),
    bytes: count(s.bytesReceived),
    packets: count(s.packetsReceived),
    lost: count(s.packetsLost),
    jitterMs: num(s.jitter) !== undefined ? (num(s.jitter) as number) * 1000 : undefined,
    bufferMs: avgMs(s.jitterBufferDelay, s.jitterBufferEmittedCount),
    nacks: count(s.nackCount),
  };
}

/** Reads one session's statistics. */
export function readSample(stats: Iterable<Stat>, at: number): Sample {
  const byId = new Map<string, Stat>();
  for (const s of stats) byId.set(s.id, s);
  const out: Sample = { at };
  let pair: Stat | undefined;
  for (const s of byId.values()) {
    if (s.type === 'inbound-rtp' && s.kind === 'video') {
      const t = track(s, byId.get(str(s.codecId) ?? ''));
      out.video = {
        ...t,
        width: num(s.frameWidth),
        height: num(s.frameHeight),
        fps: num(s.framesPerSecond),
        decoded: count(s.framesDecoded),
        dropped: count(s.framesDropped),
        keyFrames: count(s.keyFramesDecoded),
        freezes: count(s.freezeCount),
        freezeSeconds: count(s.totalFreezesDuration),
        decodeMs: avgMs(s.totalDecodeTime, s.framesDecoded),
        decoder: str(s.decoderImplementation),
        hardware: typeof s.powerEfficientDecoder === 'boolean' ? s.powerEfficientDecoder : undefined,
        plis: count(s.pliCount),
        firs: count(s.firCount),
      };
    } else if (s.type === 'inbound-rtp' && s.kind === 'audio') {
      const codec = byId.get(str(s.codecId) ?? '');
      const rate = num(codec?.clockRate);
      const channels = num(codec?.channels);
      const samples = num(s.totalSamplesReceived);
      out.audio = {
        ...track(s, codec),
        format: rate ? `${rate / 1000} kHz${channels ? `, ${channels} ch` : ''}` : undefined,
        concealed: samples ? count(s.concealedSamples) / samples : undefined,
      };
    } else if (s.type === 'transport' && str(s.selectedCandidatePairId)) {
      pair = byId.get(s.selectedCandidatePairId as string) ?? pair;
    } else if (s.type === 'candidate-pair' && !pair && (s.selected === true || (s.nominated && s.state === 'succeeded'))) {
      pair = s; // Firefox has no transport statistics
    }
  }
  if (pair) {
    const rtt = num(pair.currentRoundTripTime);
    out.rttMs = rtt !== undefined ? rtt * 1000 : undefined;
    out.availableBps = num(pair.availableIncomingBitrate);
    const local = byId.get(str(pair.localCandidateId) ?? '');
    const protocol = str(local?.protocol);
    const kind = str(local?.candidateType);
    if (protocol || kind) out.route = [protocol?.toUpperCase(), kind].filter(Boolean).join(', ');
  }
  return out;
}

export type Rates = {
  videoBps?: number;
  audioBps?: number;
  /** Share of the packets lost since the previous reading, video and audio together. */
  loss?: number;
};

/** What happened between two readings. */
export function ratesOf(prev: Sample | undefined, cur: Sample): Rates {
  const dt = prev ? (cur.at - prev.at) / 1000 : 0;
  if (!prev || dt <= 0) return {};
  const bps = (a?: Track, b?: Track) => (a && b ? Math.max(0, ((b.bytes - a.bytes) * 8) / dt) : undefined);
  let got = 0;
  let lost = 0;
  for (const k of ['video', 'audio'] as const) {
    const a = prev[k];
    const b = cur[k];
    if (!a || !b) continue;
    got += Math.max(0, b.packets - a.packets);
    lost += Math.max(0, b.lost - a.lost);
  }
  return {
    videoBps: bps(prev.video, cur.video),
    audioBps: bps(prev.audio, cur.audio),
    loss: got + lost > 0 ? lost / (got + lost) : undefined,
  };
}

/**
 * An estimate of the delay from the media server to the screen: half the
 * round trip, the jitter buffer and decoding. The streamer's own delay to
 * the server comes on top.
 */
export function delayFromServerMs(s: Sample): number | undefined {
  const v = s.video;
  if (s.rttMs === undefined || v?.bufferMs === undefined) return undefined;
  return s.rttMs / 2 + v.bufferMs + (v.decodeMs ?? 0);
}

export function formatBytes(n: number) {
  if (n >= 1e9) return `${(n / 1e9).toFixed(2)} GB`;
  if (n >= 1e6) return `${(n / 1e6).toFixed(1)} MB`;
  return `${Math.round(n / 1e3)} kB`;
}
