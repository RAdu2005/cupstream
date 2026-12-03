import clsx from 'clsx';
import { Cast, DoorOpen, Minus, UserPlus, type LucideIcon } from 'lucide-react';
import { useAccount } from '@/api/account';
import { useFriends } from '@/api/friends';
import { useAllowed, useRemoveAllowed, useSetAllowed } from '@/api/rooms';
import type { User } from '@/api/types.gen';
import { Button } from './ui';

type Access = 'none' | 'room' | 'stream';

const levels: { access: Access; label: string; title: string; icon: LucideIcon; on: string }[] = [
  { access: 'none', label: 'Off', title: 'Not on your allowed list', icon: Minus, on: 'bg-raised text-fg' },
  { access: 'room', label: 'Room', title: 'Can always enter your room', icon: DoorOpen, on: 'bg-accent/20 text-accent' },
  { access: 'stream', label: 'Co-stream', title: 'Can enter your room and stream in it', icon: Cast, on: 'bg-accent-strong text-white' },
];

/**
 * How far a friend may go in the user's link room, changed in one click: not
 * at all, in (on its allowed list), or in and streaming (a co-streamer).
 */
export function RoomAccess({ user }: { user: User }) {
  const account = useAccount();
  const slug = account.data?.roomSlug ?? '';
  const allowed = useAllowed(slug, slug !== '');
  const set = useSetAllowed(slug);
  const remove = useRemoveAllowed(slug);
  if (!slug || !allowed.data) return null;
  const entry = allowed.data.find((a) => a.user.id === user.id);
  const current: Access = !entry ? 'none' : entry.canStream ? 'stream' : 'room';
  const error = set.error ?? remove.error;

  function choose(access: Access) {
    if (access === current) return;
    if (access === 'none') remove.mutate(user.handle);
    else set.mutate({ handle: user.handle, canStream: access === 'stream' });
  }

  return (
    <span className="flex flex-wrap items-center gap-2">
      <span
        role="radiogroup"
        aria-label={`${user.displayName} in your room`}
        className="inline-flex gap-0.5 rounded-md border border-line bg-bg p-0.5"
      >
        {levels.map(({ access, label, title, icon: Icon, on }) => (
          <button
            key={access}
            type="button"
            role="radio"
            aria-checked={access === current}
            title={title}
            disabled={set.isPending || remove.isPending}
            onClick={() => choose(access)}
            className={clsx(
              'inline-flex h-6 items-center gap-1 rounded px-2 text-xs font-semibold transition-colors disabled:cursor-wait',
              access === current ? on : 'text-muted hover:text-fg',
            )}
          >
            <Icon className="size-3.5" aria-hidden /> {label}
          </button>
        ))}
      </span>
      {error && <span className="text-xs text-danger">{error.message}</span>}
    </span>
  );
}

function useAllowedIn(slug: string) {
  const allowed = useAllowed(slug, slug !== '');
  return { ...allowed, data: allowed.data && new Set(allowed.data.map((a) => a.user.id)) };
}

/**
 * The friends who are not on a room's allowed list yet, each with a button
 * to allow them: the friends part of the allowed-list picker.
 */
export function AllowFriends({ slug }: { slug: string }) {
  const friends = useFriends();
  const allowed = useAllowedIn(slug);
  const allow = useSetAllowed(slug);
  const isAllowed = allowed.data;
  if (!friends.data || !isAllowed) return null;
  const candidates = friends.data.friends.filter((f) => !isAllowed.has(f.user.id));
  if (candidates.length === 0) return null;

  return (
    <div className="space-y-1.5">
      <p className="text-sm text-muted">Your friends</p>
      <ul className="flex flex-wrap gap-2">
        {candidates.map(({ user }) => (
          <li key={user.id}>
            <Button
              variant="secondary"
              className="h-8 px-3 text-xs"
              disabled={allow.isPending}
              aria-label={`Allow ${user.displayName}`}
              onClick={() => allow.mutate({ handle: user.handle, canStream: false })}
            >
              <UserPlus className="size-3.5" aria-hidden /> {user.displayName}
            </Button>
          </li>
        ))}
      </ul>
    </div>
  );
}
