import clsx from 'clsx';
import { Loader2, Maximize, Minimize, Pause, Play, Volume2, VolumeX, X } from 'lucide-react';
import { useEffect, useRef, useState, type ReactNode } from 'react';
import type { Stream } from '@/api/types.gen';
import { CODEC_LABELS, decodedEverywhere } from '@/lib/codecs';
import { hasLow, type QualityChoice } from '@/lib/quality';
import { UNSUPPORTED_CODEC, type SessionView } from '@/lib/roomSessions';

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
  onQuality: (choice: QualityChoice) => void;
  onMute: (muted: boolean) => void;
  onVolume: (volume: number) => void;
  onPause: (paused: boolean) => void;
  onRetry: () => void;
  onClose: () => void;
  /** Clicking the video of a background tile brings it into focus. */
  onFocus?: () => void;
};

/** One watched stream: its video and controls. The session is opened by the room page. */
export function Player({ stream, session, muted, volume, paused, compact, badge, quality, ...on }: Props) {
  const box = useRef<HTMLDivElement>(null);
  const video = useRef<HTMLVideoElement>(null);
  const [frames, setFrames] = useState(false);
  const [fullscreen, setFullscreen] = useState(false);
  const media = session?.media ?? null;

  useEffect(() => {
    const v = video.current;
    if (!v || v.srcObject === media) return;
    v.srcObject = media;
    setFrames(false);
  }, [media]);

  useEffect(() => {
    if (video.current) video.current.volume = volume;
  }, [volume]);

  useEffect(() => {
    const onChange = () => setFullscreen(document.fullscreenElement === box.current);
    document.addEventListener('fullscreenchange', onChange);
    return () => document.removeEventListener('fullscreenchange', onChange);
  }, []);

  function toggleFullscreen() {
    if (document.fullscreenElement) void document.exitFullscreen();
    else void box.current?.requestFullscreen?.();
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
  } else if (!frames) {
    overlay = <Loader2 className="size-6 animate-spin text-muted" aria-label="Connecting" />;
  }

  const iconSize = compact ? 'size-3.5' : 'size-4';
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
      className={clsx('group relative overflow-hidden rounded-lg bg-black', fullscreen ? 'size-full' : 'aspect-video')}
    >
      <video
        ref={video}
        className={clsx('size-full object-contain', paused && 'opacity-40', on.onFocus && 'cursor-pointer')}
        autoPlay
        playsInline
        muted={muted}
        aria-label={label}
        onPlaying={() => setFrames(true)}
        onClick={on.onFocus}
        onDoubleClick={compact ? undefined : toggleFullscreen}
      />
      {overlay && (
        <div className="pointer-events-none absolute inset-0 flex flex-col items-center justify-center gap-2 p-4 text-center text-sm [&>*]:pointer-events-auto">
          {overlay}
        </div>
      )}
      {badge && <div className="absolute top-2 left-2">{badge}</div>}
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
          'opacity-100 sm:opacity-0 sm:group-focus-within:opacity-100 sm:group-hover:opacity-100',
        )}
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
            className="w-24 accent-accent"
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
