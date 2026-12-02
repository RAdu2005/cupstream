import { ApiError } from '@/api/client';
import type { Stream } from '@/api/types.gen';
import { canDecode, unplayableMessage } from './codecs';
import { realtime } from './realtime';
import { playWhep, type Tracks, type WhepSession } from './whep';

/**
 * What the page wants from a stream's session:
 * - `paused`: open but sending nothing, so that watching it only waits for
 *   a key frame (pre-warmed, or a tile the viewer paused);
 * - `audio`: sound only (the focused stream while the tab is hidden);
 * - `playing`: video and sound.
 */
export type Want = 'paused' | 'audio' | 'playing';

export type SessionStatus = 'connecting' | 'ready' | 'error';

/**
 * A version of a stream: what the streamer sends, or its low-quality
 * version for slow connections (sent by the desktop app, or transcoded by
 * the server while someone watches it).
 */
export type Quality = 'source' | 'low';

export type SessionView = {
  status: SessionStatus;
  /** The received tracks; null until the session is open. */
  media: MediaStream | null;
  /** The tracks the server holds back. */
  paused: Tracks;
  /** The version the session plays. */
  quality: Quality;
  error?: string;
  /** Machine-readable reason of the error, e.g. "too_many_streams". */
  code?: string;
  /** This browser cannot decode the source's video, so only the low-quality version plays. */
  sourceUnplayable?: boolean;
};

/** The server's code for a viewer whose browser cannot decode the stream's video. */
export const UNSUPPORTED_CODEC = 'unsupported_codec';

const NONE: Tracks = { video: false, audio: false };
const ALL: Tracks = { video: true, audio: true };

function tracksFor(want: Want): Tracks {
  return want === 'playing' ? NONE : want === 'audio' ? { video: true, audio: false } : ALL;
}

/** How long a new version may take to show frames before it replaces the old one. */
const SWITCH_WAIT_MS = 3000;

/**
 * How often the source's video is checked for decoded frames, and how many
 * frames received without one decoded mean that this browser cannot decode
 * it. That happens with a codec the server cannot tell apart: an H.264
 * profile, which browsers do not negotiate but decode by what the stream
 * really is.
 */
const DECODE_CHECK_MS = 2000;
const UNDECODED_FRAMES = 60;

/** The video frames a session received and decoded so far; null when the browser does not say. */
async function videoFrames(peer: RTCPeerConnection) {
  if (typeof peer.getStats !== 'function') return null;
  try {
    for (const s of (await peer.getStats()).values()) {
      if (s.type === 'inbound-rtp' && s.kind === 'video') {
        const { framesReceived: received, framesDecoded: decoded } = s as RTCInboundRtpStreamStats;
        return typeof received === 'number' && typeof decoded === 'number' ? { received, decoded } : null;
      }
    }
  } catch {
    // closed meanwhile
  }
  return null;
}

/** Waits until the session's video receives media, for up to `ms`. */
async function mediaArrives(stream: MediaStream, ms: number) {
  const track = stream.getVideoTracks?.()[0];
  if (!track?.muted) return;
  await new Promise<void>((resolve) => {
    const t = setTimeout(resolve, ms);
    track.addEventListener(
      'unmute',
      () => {
        clearTimeout(t);
        resolve();
      },
      { once: true },
    );
  });
}

type Entry = {
  streamId: string;
  /** The session shown, playing `quality`. */
  session: WhepSession | null;
  quality: Quality;
  paused: Tracks;
  /**
   * While the low-quality version plays, the source's session stays open
   * but paused, so that switching back only waits for a key frame.
   */
  spare: WhepSession | null;
  /** The version the page asked for last. */
  wished: Quality;
  /** A version that could not be opened, not tried again until the wish or the stream's low version changes. */
  refusedQuality: Quality | null;
  /**
   * The video codec ("" when not known yet) the server said this browser
   * cannot decode, or that it failed to decode: the source is not tried
   * again until the codec changes or the stream goes live again.
   */
  codecRefused: string | null;
  /** The source session whose decoded frames are being checked. */
  decodeWatched: WhepSession | null;
  view: SessionView;
  busy: boolean;
  dirty: boolean;
  /** Set after a failure; cleared by retry() or when the stream goes live again. */
  failed: boolean;
  /** A wish the server refused, not asked again until the wish changes. */
  refused: Want | null;
};

/**
 * The WHEP sessions of one room page, one per live stream. When the room
 * opens, every live stream gets a session that is paused without a preview
 * frame (pre-warming); watching a stream resumes it. Changes go to the
 * server one at a time per stream, and only the latest wish is applied, so
 * fast clicking does not queue requests.
 *
 * A stream plays its source or its low-quality version. Switching opens the
 * other version's session and swaps it in once its media arrives, so the
 * picture goes on meanwhile. While the low version plays, the source's
 * session stays open but paused, so switching back is quick. A transcoded
 * low version costs the server while its session is open, even paused, so a
 * paused stream goes back to its source.
 *
 * A browser that cannot decode the source's video (AV1 on many phones) plays
 * the low-quality version, always H.264 Constrained Baseline, alone; without
 * one, it says why, and plays it as soon as the stream has one. It is known
 * by the codec, or by the source's video arriving without a frame decoded.
 *
 * Without pausing on the server (an older media server), paused streams get
 * no session and watching opens one.
 */
export class RoomSessions {
  private entries = new Map<string, Entry>();
  private streams = new Map<string, Stream>();
  private wants = new Map<string, Want>();
  private qualities = new Map<string, Quality>();
  private listeners = new Set<() => void>();
  private snapshot: Record<string, SessionView> = {};
  private closed = false;
  /** False once the server said it cannot pause. */
  pauseSupported = true;

  constructor(private readonly open: typeof playWhep = playWhep) {}

  subscribe = (fn: () => void) => {
    this.listeners.add(fn);
    return () => void this.listeners.delete(fn);
  };

  getSnapshot = () => this.snapshot;

  /** The peer connections of the sessions shown, for statistics. */
  peers(): Map<string, RTCPeerConnection> {
    const out = new Map<string, RTCPeerConnection>();
    for (const [id, e] of this.entries) if (e.session) out.set(id, e.session.peer);
    return out;
  }

  /**
   * Applies the room's streams, what the page wants from each and which
   * version (the source when not given).
   */
  update(streams: Stream[], wants: Record<string, Want>, qualities: Record<string, Quality> = {}) {
    if (this.closed) return;
    const prev = this.streams;
    this.streams = new Map(streams.map((s) => [s.id, s]));
    this.wants = new Map(Object.entries(wants));
    this.qualities = new Map(Object.entries(qualities));
    for (const s of streams) {
      let e = this.entries.get(s.id);
      if (!e) {
        e = {
          streamId: s.id,
          session: null,
          quality: 'source',
          paused: ALL,
          spare: null,
          wished: 'source',
          refusedQuality: null,
          codecRefused: null,
          decodeWatched: null,
          view: { status: 'connecting', media: null, paused: ALL, quality: 'source' },
          busy: false,
          dirty: false,
          failed: false,
          refused: null,
        };
        this.entries.set(s.id, e);
      }
      // A stream that comes back after reconnecting gets a fresh try.
      if (s.state === 'live' && prev.get(s.id)?.state !== 'live') {
        e.failed = false;
        e.codecRefused = null;
      }
      const wished = this.qualities.get(s.id) ?? 'source';
      if (wished !== e.wished || s.lowQuality !== prev.get(s.id)?.lowQuality) e.refusedQuality = null;
      if (e.codecRefused !== null && e.codecRefused !== (s.videoCodec ?? '')) e.codecRefused = null;
      e.wished = wished;
      this.kick(e);
    }
    for (const e of this.entries.values()) if (!this.streams.has(e.streamId)) this.kick(e);
  }

  /** Tries a failed stream again. */
  retry(streamId: string) {
    const e = this.entries.get(streamId);
    if (!e) return;
    e.failed = false;
    this.setView(e, { status: 'connecting', error: undefined, code: undefined });
    this.kick(e);
  }

  /** Closes every session (leaving the page). */
  close() {
    this.closed = true;
    for (const e of this.entries.values()) {
      void e.session?.close();
      void e.spare?.close();
    }
    this.entries.clear();
    this.listeners.clear();
  }

  private emit() {
    const next: Record<string, SessionView> = {};
    for (const [id, e] of this.entries) next[id] = e.view;
    this.snapshot = next;
    for (const fn of this.listeners) fn();
  }

  private setView(e: Entry, change: Partial<SessionView>) {
    e.view = { ...e.view, ...change };
    this.emit();
  }

  private kick(e: Entry) {
    e.dirty = true;
    if (e.busy) return;
    e.busy = true;
    void (async () => {
      while (e.dirty && !this.closed) {
        e.dirty = false;
        await this.step(e);
      }
      this.watchDecoding(e);
      e.busy = false;
    })();
  }

  private async drop(e: Entry) {
    const session = e.session;
    const spare = e.spare;
    e.session = null;
    e.spare = null;
    e.paused = ALL;
    await Promise.all([session?.close(), spare?.close()]);
  }

  /**
   * Checks that the source's video, once it plays, decodes: if frames keep
   * arriving and none decodes, the source counts as one this browser cannot
   * decode. Done once a frame decodes, or when the session goes.
   */
  private watchDecoding(e: Entry) {
    const session = e.session;
    if (!session || e.quality !== 'source' || e.paused.video || e.decodeWatched === session) return;
    e.decodeWatched = session;
    const check = async () => {
      if (this.closed || e.session !== session) return;
      // Paused video receives nothing: wait for it to play again.
      const frames = e.paused.video ? { received: 0, decoded: 0 } : await videoFrames(session.peer);
      if (!frames || frames.decoded > 0 || this.closed || e.session !== session) return;
      if (frames.received >= UNDECODED_FRAMES && e.quality === 'source') {
        e.codecRefused = this.streams.get(e.streamId)?.videoCodec ?? '';
        this.kick(e);
        return;
      }
      setTimeout(() => void check(), DECODE_CHECK_MS);
    };
    setTimeout(() => void check(), DECODE_CHECK_MS);
  }

  /** Whether this browser can decode the stream's source. */
  private sourcePlayable(e: Entry, stream: Stream) {
    return canDecode(stream.videoCodec) && e.codecRefused === null;
  }

  /** The version a stream should play now. */
  private qualityFor(e: Entry, stream: Stream, want: Want): Quality {
    if (!this.sourcePlayable(e, stream)) return 'low';
    let q = e.wished;
    // A paused transcode would keep running on the server for nothing.
    if (stream.lowQuality === 'none' || (want === 'paused' && stream.lowQuality === 'transcoded')) q = 'source';
    if (q === e.refusedQuality && e.session) return e.quality;
    if (q === 'low' && e.refusedQuality === 'low') return 'source';
    return q;
  }

  /** Opens a session of one version of a stream, paused or playing. */
  private async openSession(e: Entry, quality: Quality, startPaused: boolean) {
    const query = new URLSearchParams({ tab: realtime.tabId });
    if (quality === 'low') query.set('quality', 'low');
    if (startPaused) {
      query.set('paused', 'true');
      query.set('preview', 'false');
    }
    const session: WhepSession = await this.open(`/api/streams/${e.streamId}/whep?${query}`, (state) => {
      if (state !== 'failed') return;
      const stream = this.streams.get(e.streamId);
      if (session === e.spare) {
        e.spare = null;
        void session.close();
      } else if (session === e.session && e.quality === 'low' && stream && this.sourcePlayable(e, stream)) {
        // The low version went away: back to the source.
        e.refusedQuality = 'low';
        void this.drop(e).then(() => this.kick(e));
        this.setView(e, { status: 'connecting', media: null });
      } else if (session === e.session) {
        void this.drop(e);
        e.failed = true;
        this.setView(e, { status: 'error', media: null, error: 'The connection to the media server failed.' });
      }
    });
    return session;
  }

  /** Brings one stream's session a step closer to what the page wants. */
  private async step(e: Entry) {
    const stream = this.streams.get(e.streamId);
    const want = this.wants.get(e.streamId) ?? 'paused';
    if (!stream) {
      await this.drop(e);
      this.entries.delete(e.streamId);
      this.emit();
      return;
    }
    if (stream.state !== 'live' || (want === 'paused' && !this.pauseSupported)) {
      if (e.session) {
        await this.drop(e);
        this.setView(e, { status: 'connecting', media: null, paused: ALL });
      }
      return;
    }
    if (e.failed) return;
    const playable = this.sourcePlayable(e, stream);
    if (playable === !!e.view.sourceUnplayable) this.setView(e, { sourceUnplayable: !playable });
    if (
      !playable &&
      (stream.lowQuality === 'none' ||
        e.refusedQuality === 'low' ||
        (want === 'paused' && stream.lowQuality === 'transcoded'))
    ) {
      await this.unplayable(e, stream, want);
      return;
    }
    const quality = this.qualityFor(e, stream, want);

    if (!e.session) {
      const startPaused = want !== 'playing' && this.pauseSupported;
      this.setView(e, { status: 'connecting', error: undefined, code: undefined });
      try {
        e.session = await this.openSession(e, quality, startPaused);
      } catch (err) {
        if (err instanceof ApiError && err.code === 'pause_unsupported') {
          this.pauseSupported = false;
          e.dirty = true;
          return;
        }
        if (err instanceof ApiError && err.code === UNSUPPORTED_CODEC && quality === 'source') {
          // The browser cannot decode the source after all: the low version, if any, plays.
          e.codecRefused = stream.videoCodec ?? '';
          e.dirty = true;
          return;
        }
        if (quality === 'low') {
          // Play the source rather than nothing.
          e.refusedQuality = 'low';
          e.dirty = true;
          return;
        }
        e.failed = true;
        this.fail(e, err);
        return;
      }
      if (this.closed || !this.streams.has(e.streamId)) {
        await this.drop(e);
        return;
      }
      e.quality = quality;
      e.paused = startPaused ? ALL : NONE;
      this.setView(e, { status: 'ready', media: e.session.stream, paused: e.paused, quality });
      e.dirty = true; // the wish may have changed meanwhile
      return;
    }

    if (quality !== e.quality) {
      await this.switchTo(e, quality, want);
      e.dirty = true;
      return;
    }

    if (want !== e.refused) e.refused = null;
    if (e.refused) return;
    const target = this.pauseSupported ? tracksFor(want) : NONE;
    const toPause = { video: target.video && !e.paused.video, audio: target.audio && !e.paused.audio };
    const toResume = { video: !target.video && e.paused.video, audio: !target.audio && e.paused.audio };
    if (!toPause.video && !toPause.audio && !toResume.video && !toResume.audio) return;
    try {
      if (toPause.video || toPause.audio) {
        await e.session.control('pause', toPause);
        e.paused = { video: e.paused.video || toPause.video, audio: e.paused.audio || toPause.audio };
      }
      if (toResume.video || toResume.audio) {
        await e.session.control('resume', toResume);
        e.paused = target;
      }
    } catch (err) {
      if (err instanceof ApiError && err.status === 404) {
        // The server closed the session (the stream restarted): open another.
        await this.drop(e);
        e.dirty = true;
        return;
      }
      if (err instanceof ApiError && err.code === 'pause_unsupported') {
        this.pauseSupported = false;
        e.dirty = true;
        return;
      }
      // Refused, e.g. too many streams: stay as we are and say why.
      e.refused = want;
      this.setView(e, { paused: e.paused });
      this.fail(e, err);
      return;
    }
    this.setView(e, { status: 'ready', paused: e.paused, error: undefined, code: undefined });
  }

  /**
   * Replaces the session shown with one of the other version, which starts
   * playing or paused as the page wants. The picture goes on until the new
   * session receives media.
   */
  private async switchTo(e: Entry, quality: Quality, want: Want) {
    const old = e.session!;
    const startPaused = want !== 'playing' && this.pauseSupported;
    let next: WhepSession | null = null;
    let paused = startPaused ? ALL : NONE;
    if (quality === 'source' && e.spare) {
      // The source's paused session: resume what the page wants.
      next = e.spare;
      e.spare = null;
      const target = tracksFor(want);
      try {
        if (!target.video || !target.audio)
          await next.control('resume', { video: !target.video, audio: !target.audio });
        paused = target;
      } catch {
        void next.close(); // closed by the server meanwhile: open another
        next = null;
        paused = startPaused ? ALL : NONE;
      }
    }
    if (!next) {
      try {
        next = await this.openSession(e, quality, startPaused);
      } catch (err) {
        if (err instanceof ApiError && err.code === UNSUPPORTED_CODEC && quality === 'source') {
          e.codecRefused = this.streams.get(e.streamId)?.videoCodec ?? '';
          return; // the low version goes on
        }
        // Keep playing what plays, and say why when the source was refused.
        e.refusedQuality = quality;
        if (quality === 'source') this.fail(e, err);
        return;
      }
    }
    if (!startPaused) await mediaArrives(next.stream, SWITCH_WAIT_MS);
    if (this.closed || !this.streams.has(e.streamId) || e.session !== old) {
      await next.close();
      return;
    }
    e.session = next;
    e.quality = quality;
    e.paused = paused;
    this.setView(e, { status: 'ready', media: next.stream, paused, quality, error: undefined, code: undefined });
    const stream = this.streams.get(e.streamId);
    if (quality === 'low' && this.pauseSupported && stream && this.sourcePlayable(e, stream)) {
      try {
        await old.control('pause', ALL);
        e.spare = old;
        return;
      } catch {
        // closed meanwhile
      }
    }
    await old.close();
  }

  /**
   * A stream whose source this browser cannot decode, with no low-quality
   * version to play instead (or a transcode, which a paused stream would keep
   * running for nothing): no session, and without a low version, the reason.
   * It plays once the stream's low version or codec changes.
   */
  private async unplayable(e: Entry, stream: Stream, want: Want) {
    if (e.session) await this.drop(e);
    const paused = want === 'paused' && stream.lowQuality === 'transcoded' && e.refusedQuality !== 'low';
    const error = paused ? undefined : unplayableMessage(stream.videoCodec, stream.user.displayName);
    if (e.view.media || e.view.error !== error) {
      this.setView(e, {
        status: error ? 'error' : 'connecting',
        media: null,
        paused: ALL,
        error,
        code: error ? UNSUPPORTED_CODEC : undefined,
      });
    }
  }

  private fail(e: Entry, err: unknown) {
    const error = err instanceof Error ? err.message : String(err);
    const code = err instanceof ApiError ? err.code : undefined;
    this.setView(e, { status: e.session ? 'ready' : 'error', error, code });
  }
}
