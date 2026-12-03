import { X } from 'lucide-react';
import { useEffect, useRef, useState, type RefObject } from 'react';
import type { Stream, ViewerStats } from '@/api/types.gen';
import { formatBitrate } from '@/lib/bandwidth';
import { delayFromServerMs, formatBytes, NERD_STATS_INTERVAL_MS, ratesOf, readSample, type Rates, type Sample } from '@/lib/nerdStats';
import type { QualityChoice } from '@/lib/quality';
import type { SessionView } from '@/lib/roomSessions';
import { knownCapacity } from '@/lib/useBandwidth';

type Props = {
  stream: Stream;
  session: SessionView | undefined;
  quality: QualityChoice;
  /** The peer connection of the session shown, which changes with the version played. */
  peer: () => RTCPeerConnection | undefined;
  video: RefObject<HTMLVideoElement | null>;
  /** How the streamer's viewers receive the stream; only the streamer gets it. */
  viewerStats?: ViewerStats;
  onClose: () => void;
};

type Reading = { sample: Sample; rates: Rates; viewport?: string };

const sourceLabel: Record<Stream['source'], string> = { app: 'the app', web: 'a browser', obs: 'OBS' };
const lowLabel: Record<Stream['lowQuality'], string> = {
  none: 'none',
  sent: 'sent by the app',
  transcoded: 'transcoded by the server',
};

const ms = (n?: number) => (n === undefined ? undefined : `${Math.round(n)} ms`);
const pct = (r?: number) => (r === undefined ? undefined : `${(r * 100).toFixed(r > 0 && r < 0.001 ? 2 : 1)}%`);
const rate = (bps?: number) => (bps === undefined ? undefined : formatBitrate(bps));
const join = (...parts: (string | false | undefined)[]) => parts.filter(Boolean).join(', ') || undefined;

/** A stream's statistics over its video, like YouTube's "Stats for nerds". */
export function StatsForNerds({ stream, session, quality, peer, video, viewerStats, onClose }: Props) {
  const [reading, setReading] = useState<Reading | null>(null);
  const peerOf = useRef(peer);
  peerOf.current = peer;

  useEffect(() => {
    let prev: Sample | undefined;
    let prevPeer: RTCPeerConnection | undefined;
    let stopped = false;
    const tick = async () => {
      const pc = peerOf.current();
      if (pc !== prevPeer) prev = undefined; // another session: its counters start over
      prevPeer = pc;
      let stats: RTCStatsReport | undefined;
      try {
        stats = await pc?.getStats();
      } catch {
        // closed meanwhile
      }
      if (stopped) return;
      const sample = stats ? readSample(stats.values(), performance.now()) : { at: performance.now() };
      const v = video.current;
      const viewport = v?.clientWidth
        ? `${v.clientWidth}×${v.clientHeight} ×${Number(window.devicePixelRatio.toFixed(2))}`
        : undefined;
      setReading({ sample, rates: ratesOf(prev, sample), viewport });
      prev = sample;
    };
    void tick();
    const t = setInterval(() => void tick(), NERD_STATS_INTERVAL_MS);
    return () => {
      stopped = true;
      clearInterval(t);
    };
  }, [video]);

  const s = reading?.sample;
  const r = reading?.rates ?? {};
  const v = s?.video;
  const a = s?.audio;
  const playingLow = session?.quality === 'low';
  const capacity = knownCapacity();
  const sections: [string, [string, string | undefined][]][] = [
    [
      'Stream',
      [
        ['Streamer', `${stream.user.displayName}, from ${sourceLabel[stream.source]}`],
        [
          'Version',
          join(playingLow ? 'Low quality' : 'Source', quality === 'auto' && 'chosen automatically', session?.sourceUnplayable && 'the source cannot play here'),
        ],
        ['State', join(stream.state, session?.paused.video && (session.paused.audio ? 'paused' : 'sound only'))],
        ['ID', stream.id],
      ],
    ],
    [
      'Video',
      [
        ['Resolution', v?.width ? join(`${v.width}×${v.height}`, v.fps !== undefined && `${Math.round(v.fps)} fps`) : undefined],
        ['Viewport', reading?.viewport],
        ['Codec', v?.codec],
        ['Decoder', join(v?.decoder, v?.hardware !== undefined && (v.hardware ? 'hardware' : 'software'))],
        ['Bitrate', rate(r.videoBps)],
        ['Frames', v && `${v.dropped} dropped of ${v.decoded}`],
        ['Freezes', v && `${v.freezes}${v.freezes ? ` (${v.freezeSeconds.toFixed(1)} s)` : ''}`],
        ['Decode time', v?.decodeMs !== undefined ? `${v.decodeMs.toFixed(1)} ms per frame` : undefined],
        ['Key frames', v && `${v.keyFrames} decoded, ${v.plis + v.firs} requested`],
      ],
    ],
    [
      'Audio',
      [
        ['Codec', join(a?.codec, a?.format)],
        ['Bitrate', rate(r.audioBps)],
        ['Concealed', pct(a?.concealed)],
      ],
    ],
    [
      'Connection',
      [
        ['Round trip', ms(s?.rttMs)],
        ['Jitter', ms(v?.jitterMs ?? a?.jitterMs)],
        ['Jitter buffer', join(v?.bufferMs !== undefined && `video ${ms(v.bufferMs)}`, a?.bufferMs !== undefined && `audio ${ms(a.bufferMs)}`)],
        ['Delay from server', s && ms(delayFromServerMs(s)) && `about ${ms(delayFromServerMs(s))}`],
        ['Packet loss', join(pct(r.loss), v && a && `${v.lost + a.lost} lost in all`)],
        ['Retransmissions', v && `${v.nacks + (a?.nacks ?? 0)} asked`],
        ['Bandwidth', join(rate(s?.availableBps) && `${rate(s?.availableBps)} (browser)`, capacity !== null && `${formatBitrate(capacity)} (measured)`)],
        ['Route', s?.route],
        ['Received', v || a ? formatBytes((v?.bytes ?? 0) + (a?.bytes ?? 0)) : undefined],
      ],
    ],
    [
      'Server',
      [
        ['From the streamer', join(formatBitrate(stream.bitrate), `${pct(stream.lossRatio)} lost`)],
        ['Low quality', join(lowLabel[stream.lowQuality], !!stream.lowBitrate && formatBitrate(stream.lowBitrate))],
        ['Key frame interval', stream.keyFrameInterval ? `${stream.keyFrameInterval.toFixed(1)} s` : undefined],
        ['Viewers', String(stream.viewers)],
      ],
    ],
  ];
  if (viewerStats && viewerStats.viewers > 0) {
    sections.push([
      'Your viewers',
      [
        ['Each receives', formatBitrate(viewerStats.bitrate / viewerStats.viewers)],
        ['Worst loss', pct(viewerStats.maxLossRatio)],
        ['Worst jitter', ms(viewerStats.maxJitterMs)],
        ['Worst round trip', ms(viewerStats.maxRttMs)],
      ],
    ]);
  }

  return (
    <div
      role="region"
      aria-label="Stats for nerds"
      className="absolute top-2 left-2 z-10 max-h-[calc(100%-3.75rem)] w-[min(22rem,calc(100%-1rem))] overflow-y-auto overscroll-contain rounded-md bg-black/80 px-2.5 py-2 font-mono text-[11px] leading-snug"
    >
      <div className="flex items-center justify-between gap-2">
        <span className="font-semibold">Stats for nerds</span>
        <button aria-label="Close stats for nerds" className="rounded p-0.5 hover:bg-white/15" onClick={onClose}>
          <X className="size-3.5" />
        </button>
      </div>
      {sections.map(([title, rows]) => (
        <section key={title} aria-label={title} className="mt-1.5">
          <h3 className="text-muted">{title}</h3>
          <dl className="grid grid-cols-[auto_minmax(0,1fr)] gap-x-3">
            {rows.map(([label, value]) => (
              <div key={label} className="contents">
                <dt className="text-muted">{label}</dt>
                <dd className="break-words">{value ?? '–'}</dd>
              </div>
            ))}
          </dl>
        </section>
      ))}
    </div>
  );
}
