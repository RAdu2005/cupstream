import clsx from 'clsx';
import { Activity, Loader2, Maximize, Minimize, Pause, Play, Volume2, VolumeX, X } from 'lucide-react';
import { useEffect, useRef, useState, type PointerEvent, type ReactNode } from 'react';
import type { Stream, ViewerStats } from '@/api/types.gen';
import { CODEC_LABELS, decodedEverywhere } from '@/lib/codecs';
import { hasLow, type QualityChoice } from '@/lib/quality';
import { UNSUPPORTED_CODEC, type SessionView } from '@/lib/roomSessions';
import { StatsForNerds } from './StatsForNerds';

type Props = {
  stream: Stream;
  /** The stream's session; undefined until the page opened one. */
  session: SessionView | undefined;
  muted: boolean;
  volume: number;
  /** Paused by the viewer. */
  paused: boolean;
  /** A small background tile in the focus layout. */
  compact?: boolean;
  /** Shown over the video, e.g. a badge about the stream's quality. */
  badge?: ReactNode;
  /** The viewer's quality choice; the picker shows when the stream has a low-quality version. */
  quality: QualityChoice;
  /** The peer connection of the session shown, for the stats for nerds. */
  peer: () => RTCPeerConnection | undefined;
  /** How the streamer's viewers receive the stream; only the streamer gets it. */
  viewerStats?: ViewerStats;
  onQuality: (choice: QualityChoice) => void;
  onMute: (muted: boolean) => void;
  onVolume: (volume: number) => void;
  onPause: (paused: boolean) => void;
  onRetry: () => void;
  onClose: () => void;
  /** Clicking the video of a background tile brings it into focus. */
  onFocus?: () => void;
};

/** How long the controls stay after the last mouse move or tap. */
const CONTROLS_MS = 3000;

/** How long after leaving iOS's fullscreen player a pause is iOS's doing. */
const LEAVING_FULLSCREEN_MS = 2000;

type WebkitDocument = Document & { webkitFullscreenElement?: Element | null; webkitExitFullscreen?: () => void };
type WebkitElement = HTMLElement & { webkitRequestFullscreen?: () => void };
type WebkitVideo = HTMLVideoElement & { webkitEnterFullscreen?: () => void };

/** One watched stream: its video and controls. The session is opened by the room page. */
export function Player({ stream, session, muted, volume, paused, compact, badge, quality, peer, viewerStats, ...on }: Props) {
  const box = useRef<HTMLDivElement>(null);
  const video = useRef<HTMLVideoElement>(null);
  const [frames, setFrames] = useState(false);
  const [fullscreen, setFullscreen] = useState(false);
  const [stats, setStats] = useState(false);
  /** The video stopped though the viewer did not pause it (iOS does this). */
  const [halted, setHalted] = useState(false);
  const media = session?.media ?? null;

  // The controls show while the mouse moves over the video or rests on them,
  // and on touch screens a tap on the video shows or hides them.
  const [shown, setShown] = useState(false);
  const hideTimer = useRef<ReturnType<typeof setTimeout>>(undefined);
  const overControls = useRef(false);
  const lastPointer = useRef('mouse');
  function reveal() {
    setShown(true);
    clearTimeout(hideTimer.current);
    hideTimer.current = setTimeout(() => !overControls.current && setShown(false), CONTROLS_MS);
  }
  function hide() {
    clearTimeout(hideTimer.current);
    setShown(false);
  }
  useEffect(() => () => clearTimeout(hideTimer.current), []);
  const mouse = (e: PointerEvent) => e.pointerType === 'mouse';

  useEffect(() => {
    const v = video.current;
    if (!v || v.srcObject === media) return;
    v.srcObject = media;
    setFrames(false);
    setHalted(false);
  }, [media]);

  useEffect(() => {
    if (video.current) video.current.volume = volume;
  }, [volume]);

  useEffect(() => {
    const doc = document as WebkitDocument;
    const onChange = () => setFullscreen(!!box.current && (doc.fullscreenElement ?? doc.webkitFullscreenElement) === box.current);
    document.addEventListener('fullscreenchange', onChange);
    document.addEventListener('webkitfullscreenchange', onChange);
    // iOS pauses the video when it leaves its own fullscreen player, a moment
    // after saying so, and the picture can stay frozen even once it plays
    // again unless the stream is attached anew. The first pause shortly after
    // is undone; any other shows the Resume button (see `halted`).
    const v = video.current;
    let leaving: ReturnType<typeof setTimeout> | undefined;
    const play = () => v?.play().catch(() => setHalted(true));
    const onEnd = () => {
      if (!v) return;
      const media = v.srcObject;
      v.srcObject = null;
      v.srcObject = media;
      clearTimeout(leaving);
      leaving = setTimeout(() => (leaving = undefined), LEAVING_FULLSCREEN_MS);
      void play();
    };
    const onPause = () => {
      if (!leaving) return setHalted(true);
      clearTimeout(leaving);
      leaving = undefined;
      void play();
    };
    v?.addEventListener('webkitendfullscreen', onEnd);
    v?.addEventListener('pause', onPause);
    return () => {
      document.removeEventListener('fullscreenchange', onChange);
      document.removeEventListener('webkitfullscreenchange', onChange);
      v?.removeEventListener('webkitendfullscreen', onEnd);
      v?.removeEventListener('pause', onPause);
      clearTimeout(leaving);
    };
  }, []);

  /**
   * Fullscreen for the player and its controls where the browser allows it.
   * An iPhone only shows a video fullscreen in its own player, controls and all.
   */
  function toggleFullscreen() {
    const doc = document as WebkitDocument;
    if (doc.fullscreenElement ?? doc.webkitFullscreenElement) {
      if (doc.exitFullscreen) void doc.exitFullscreen().catch(() => undefined);
      else doc.webkitExitFullscreen?.();
      return;
    }
    const el = box.current as WebkitElement | null;
    const v = video.current as WebkitVideo | null;
    if (el?.requestFullscreen) {
      void el.requestFullscreen().then(() => v && lockLandscape(v), () => undefined);
    } else if (el?.webkitRequestFullscreen) {
      el.webkitRequestFullscreen();
    } else {
      v?.webkitEnterFullscreen?.();
    }
  }

  const label = `${stream.user.displayName}'s stream`;
  let overlay: ReactNode = null;
  if (stream.state !== 'live') {
    overlay = <p className="text-sm text-muted">{stream.state === 'starting' ? 'Starting…' : 'Reconnecting…'}</p>;
  } else if (session?.status === 'error') {
    overlay = (
      <>
        <p>{session.error}</p>
        {session.code !== UNSUPPORTED_CODEC && (
          <button className="font-semibold text-accent hover:underline" onClick={on.onRetry}>
            Try again
          </button>
        )}
      </>
    );
  } else if (paused) {
    overlay = (
      <button className="flex flex-col items-center gap-1 text-sm font-semibold" onClick={() => on.onPause(false)}>
        <Play className="size-8" aria-hidden /> Resume
      </button>
    );
  } else if (halted) {
    overlay = (
      <button
        className="flex flex-col items-center gap-1 text-sm font-semibold"
        onClick={() => void video.current?.play().catch(() => undefined)}
      >
        <Play className="size-8" aria-hidden /> Resume
      </button>
    );
  } else if (!frames) {
    overlay = <Loader2 className="size-6 animate-spin text-muted" aria-label="Connecting" />;
  }

  const iconSize = compact ? 'size-3.5' : 'size-4';
  const controls = shown || paused;
  const low = session?.quality === 'low';
  // Only the low-quality version plays when this browser cannot decode the source.
  const sourceUnplayable = !!session?.sourceUnplayable;
  // Not for H.264: the codec is not what this browser lacks.
  const codec = stream.videoCodec && !decodedEverywhere(stream.videoCodec) && CODEC_LABELS[stream.videoCodec];
  return (
    <div
      ref={box}
      role="group"
      aria-label={label}
      className={clsx(
        'relative overflow-hidden rounded-lg bg-black',
        // A landscape phone sees the whole player, controls included.
        fullscreen ? 'size-full' : 'mx-auto aspect-video max-h-[100dvh]',
        fullscreen && !controls && 'cursor-none',
      )}
      onPointerDown={(e) => {
        lastPointer.current = e.pointerType;
        if (!mouse(e) && shown) reveal(); // a tap on the controls keeps them
      }}
      onPointerMove={(e) => mouse(e) && reveal()}
      onPointerLeave={(e) => mouse(e) && hide()}
    >
      <video
        ref={video}
        className={clsx('size-full object-contain', paused && 'opacity-40', on.onFocus && 'cursor-pointer')}
        autoPlay
        playsInline
        muted={muted}
        aria-label={label}
        onPlaying={() => {
          setFrames(true);
          setHalted(false);
          reveal(); // so that touch screens show where the controls are
        }}
        onClick={() => {
          if (on.onFocus) on.onFocus();
          else if (lastPointer.current !== 'mouse') (shown ? hide : reveal)();
        }}
        onDoubleClick={compact ? undefined : toggleFullscreen}
      />
      {overlay && (
        <div className="pointer-events-none absolute inset-0 flex flex-col items-center justify-center gap-2 p-4 text-center text-sm [&>*]:pointer-events-auto">
          {overlay}
        </div>
      )}
      {badge && <div className="absolute top-2 left-2">{badge}</div>}
      {stats && !compact && (
        <StatsForNerds
          stream={stream}
          session={session}
          quality={quality}
          peer={peer}
          video={video}
          viewerStats={viewerStats}
          onClose={() => setStats(false)}
        />
      )}
      {low && (
        <span
          className="absolute top-2 right-2 rounded bg-black/70 px-1.5 py-0.5 text-xs font-semibold"
          title="Playing the low-quality version"
        >
          Low quality
        </span>
      )}
      {session?.error && session.status === 'ready' && (
        <p role="alert" className="absolute inset-x-2 top-2 rounded bg-black/70 px-2 py-1 text-xs">
          {session.error}
        </p>
      )}
      <div
        className={clsx(
          'absolute inset-x-0 bottom-0 flex items-center gap-1 bg-gradient-to-t from-black/80 to-transparent p-1.5 transition-opacity',
          // Hidden controls let taps through to the video, which shows them; the keyboard shows them too.
          !controls && 'pointer-events-none opacity-0 has-focus-visible:pointer-events-auto has-focus-visible:opacity-100',
        )}
        onPointerEnter={(e) => mouse(e) && (overControls.current = true)}
        onPointerLeave={(e) => {
          if (!mouse(e)) return;
          overControls.current = false;
          reveal();
        }}
      >
        <Control label={paused ? 'Resume' : 'Pause'} onClick={() => on.onPause(!paused)}>
          {paused ? <Play className={iconSize} /> : <Pause className={iconSize} />}
        </Control>
        <Control label={muted ? 'Unmute' : 'Mute'} onClick={() => on.onMute(!muted)}>
          {muted ? <VolumeX className={iconSize} /> : <Volume2 className={iconSize} />}
        </Control>
        {!compact && (
          <input
            type="range"
            min={0}
            max={1}
            step={0.05}
            value={muted ? 0 : volume}
            onChange={(e) => on.onVolume(Number(e.target.value))}
            aria-label={`Volume of ${label}`}
            // Phones set the volume with their buttons; iOS ignores it here anyway.
            className="hidden w-24 accent-accent pointer-fine:block"
          />
        )}
        <span className="flex-1 truncate px-1 text-xs font-semibold">{stream.user.displayName}</span>
        {!compact && hasLow(stream) && (
          <select
            value={sourceUnplayable && quality === 'source' ? 'low' : quality}
            onChange={(e) => on.onQuality(e.target.value as QualityChoice)}
            aria-label={`Quality of ${label}`}
            title="Quality"
            className="rounded bg-black/60 px-1 py-1 text-xs hover:bg-white/15"
          >
            <option value="auto">{quality === 'auto' && low ? 'Auto (low)' : 'Auto'}</option>
            <option value="source" disabled={sourceUnplayable}>
              {sourceUnplayable ? `Source (${codec ? `${codec}, ` : ''}not supported)` : 'Source'}
            </option>
            <option value="low">Low</option>
          </select>
        )}
        {!compact && (
          <Control label={stats ? 'Hide stats for nerds' : 'Stats for nerds'} onClick={() => setStats(!stats)}>
            <Activity className={iconSize} />
          </Control>
        )}
        {!compact && (
          <Control label={fullscreen ? 'Exit fullscreen' : 'Fullscreen'} onClick={toggleFullscreen}>
            {fullscreen ? <Minimize className={iconSize} /> : <Maximize className={iconSize} />}
          </Control>
        )}
        <Control label="Stop watching" onClick={on.onClose}>
          <X className={iconSize} />
        </Control>
      </div>
    </div>
  );
}

function Control({ label, onClick, children }: { label: string; onClick: () => void; children: ReactNode }) {
  return (
    <button className="rounded p-1.5 hover:bg-white/15" aria-label={label} title={label} onClick={onClick}>
      {children}
    </button>
  );
}

/** Phones turn to landscape for a wide fullscreen video, where the browser allows locking it (Android). */
function lockLandscape(v: HTMLVideoElement) {
  if (!window.matchMedia?.('(pointer: coarse)').matches || v.videoWidth < v.videoHeight) return;
  const orientation = screen.orientation as ScreenOrientation & { lock?: (o: string) => Promise<void> };
  void orientation?.lock?.('landscape').catch(() => undefined);
}
