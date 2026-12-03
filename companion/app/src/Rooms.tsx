import { useState } from 'react';
import clsx from 'clsx';
import type { RoomChoice, StreamRoom, StreamRooms } from './api';

/** The room a choice streams in now, falling back to the user's own (as the app does). */
export function chosenRoom(rooms: StreamRooms, choice: RoomChoice): StreamRoom {
  const room =
    choice.kind === 'voice' ? rooms.voice : choice.kind === 'room' ? rooms.others.find((r) => r.slug === choice.slug) : null;
  return room ?? rooms.own;
}

/** A room by its slug, among those the user may stream in. */
export function findRoom(rooms: StreamRooms, slug: string): StreamRoom | undefined {
  return [rooms.own, ...(rooms.voice ? [rooms.voice] : []), ...rooms.others].find((r) => r.slug === slug);
}

/** How a sentence names a room: "my room", "#general", "Ana's room". */
export function roomLabel(rooms: StreamRooms, room: StreamRoom): string {
  if (room.slug === rooms.own.slug) return 'my room';
  return room.kind === 'discord' ? room.name : `${room.name}'s room`;
}

/**
 * Where Go live streams: the user's room and their voice channel's, then
 * the rooms of others that let them co-stream, folded away unless one of
 * them is chosen.
 */
export function RoomPicker({
  rooms,
  choice,
  disabled,
  onChoose,
}: {
  rooms: StreamRooms;
  choice: RoomChoice;
  disabled: boolean;
  onChoose: (choice: RoomChoice) => void;
}) {
  const chosen = chosenRoom(rooms, choice);
  const [open, setOpen] = useState(() => rooms.others.some((r) => r.slug === chosen.slug));
  const liveOthers = rooms.others.filter((r) => r.live.length > 0);

  return (
    <div className="space-y-1.5" role="radiogroup" aria-label="Stream to">
      <p className="text-sm font-medium">Stream to</p>
      <Row
        title="My room"
        detail={rooms.own.live.length > 0 ? liveText(rooms.own.live) : rooms.own.url}
        room={rooms.own}
        selected={chosen.slug === rooms.own.slug}
        disabled={disabled}
        onSelect={() => onChoose({ kind: 'mine' })}
      />
      {rooms.voice && (
        <Row
          title={`Discord: ${rooms.voice.name}`}
          detail={
            rooms.voice.live.length > 0
              ? liveText(rooms.voice.live)
              : `The voice channel you're in${rooms.voice.guild ? ` on ${rooms.voice.guild}` : ''}`
          }
          room={rooms.voice}
          selected={chosen.slug === rooms.voice.slug}
          disabled={disabled}
          onSelect={() => onChoose({ kind: 'voice' })}
        />
      )}
      {rooms.others.length > 0 && (
        <>
          <button
            type="button"
            aria-expanded={open}
            onClick={() => setOpen(!open)}
            className="flex w-full items-center gap-2 px-0.5 py-2 text-left text-sm font-medium"
          >
            <span className="w-2.5 text-[11px] text-muted" aria-hidden>
              {open ? '▼' : '▶'}
            </span>
            Friends' rooms ({rooms.others.length})
            {!open && liveOthers.length > 0 && (
              <span className="ml-auto flex items-center gap-1.5 text-xs font-normal text-muted">
                <span className="size-2 rounded-full bg-live" aria-hidden />
                {liveOthers.length === 1 ? `${liveOthers[0]!.name}'s room is live` : `${liveOthers.length} rooms are live`}
              </span>
            )}
          </button>
          {open &&
            rooms.others.map((r) => (
              <Row
                key={r.slug}
                title={r.kind === 'discord' ? `Discord: ${r.name}` : `${r.name}'s room`}
                detail={liveText(r.live)}
                room={r}
                selected={chosen.slug === r.slug}
                disabled={disabled}
                onSelect={() => onChoose({ kind: 'room', slug: r.slug })}
              />
            ))}
        </>
      )}
    </div>
  );
}

function Row({
  title,
  detail,
  room,
  selected,
  disabled,
  onSelect,
}: {
  title: string;
  detail: string;
  room: StreamRoom;
  selected: boolean;
  disabled: boolean;
  onSelect: () => void;
}) {
  return (
    <button
      type="button"
      role="radio"
      aria-checked={selected}
      disabled={disabled}
      onClick={onSelect}
      className={clsx(
        'flex w-full items-center gap-2.5 rounded-lg border px-3 py-2.5 text-left transition-colors disabled:cursor-not-allowed disabled:opacity-50',
        selected ? 'border-accent bg-raised' : 'border-line hover:bg-raised',
      )}
    >
      <span
        className={clsx('size-3.5 shrink-0 rounded-full', selected ? 'border-4 border-accent' : 'border-2 border-line')}
        aria-hidden
      />
      <span className="flex min-w-0 flex-1 flex-col">
        <span className="truncate text-sm">{title}</span>
        <span className="truncate text-xs text-muted">{detail}</span>
      </span>
      {room.live.length > 0 && (
        <span className="shrink-0 rounded bg-live px-1.5 py-0.5 text-[11px] font-bold text-white">{room.live.length} LIVE</span>
      )}
    </button>
  );
}

/** "Nobody live", "Ana is live", "Ana and Vlad are live", "Ana, Vlad and 2 others are live". */
function liveText(names: string[]): string {
  switch (names.length) {
    case 0:
      return 'Nobody live';
    case 1:
      return `${names[0]} is live`;
    case 2:
      return `${names[0]} and ${names[1]} are live`;
    default:
      return `${names[0]}, ${names[1]} and ${names.length - 2} others are live`;
  }
}
