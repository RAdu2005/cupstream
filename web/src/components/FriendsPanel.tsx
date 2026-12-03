import { MoreHorizontal, Play, Search, X } from 'lucide-react';
import { useEffect, useId, useRef, useState, type ButtonHTMLAttributes, type FormEvent, type ReactNode } from 'react';
import { Link, useLocation, useNavigate } from 'react-router';
import { useAccount } from '@/api/account';
import { ApiError } from '@/api/client';
import {
  useAcceptRequest,
  useBlock,
  useBlocked,
  useDismissSuggestion,
  useFriends,
  useFriendsLive,
  useLookup,
  useRemoveRequest,
  useSendRequest,
  useSuggestions,
  useUnblock,
  useUnfriend,
} from '@/api/friends';
import type { LiveFriend, User, UserRelation } from '@/api/types.gen';
import { RoomAccess } from '@/components/AllowFriends';
import { Button, buttonClass, InfoTip, Input } from '@/components/ui';

/** The search parameter that opens the friends panel over the current page. */
const PARAM = 'friends';

/** Whether the friends panel is open, and how to open or close it. */
export function useFriendsPanel() {
  const location = useLocation();
  const navigate = useNavigate();
  const params = new URLSearchParams(location.search);
  const open = params.has(PARAM);
  const set = (next: boolean) => {
    if (next) params.set(PARAM, '');
    else params.delete(PARAM);
    // `?friends` rather than `?friends=`.
    const search = params.toString().replace(/=(?=&|$)/g, '');
    navigate({ pathname: location.pathname, search: search && `?${search}`, hash: location.hash });
  };
  return { open, show: () => set(true), hide: () => set(false), toggle: () => set(!open) };
}

/**
 * Friends, requests and suggestions in a panel that slides in from the right
 * over whatever page is open. It is open while the URL has `?friends`, so
 * links can open it and Back closes it.
 */
export function FriendsPanel() {
  const { open, hide } = useFriendsPanel();
  const id = useId();
  // The contents stay rendered while the panel slides out, and are dropped once
  // it is gone, so a closed panel does not keep fetching.
  const [present, setPresent] = useState(open);
  if (open && !present) setPresent(true);

  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => e.key === 'Escape' && hide();
    window.addEventListener('keydown', onKey);
    const overflow = document.body.style.overflow;
    document.body.style.overflow = 'hidden';
    return () => {
      window.removeEventListener('keydown', onKey);
      document.body.style.overflow = overflow;
    };
  });

  return (
    <>
      <div
        aria-hidden
        onClick={hide}
        className={`fixed inset-0 z-40 bg-black/50 transition-opacity duration-200 ${open ? 'opacity-100' : 'pointer-events-none opacity-0'}`}
      />
      <aside
        role="dialog"
        aria-modal="true"
        aria-labelledby={id}
        aria-hidden={!open}
        inert={!open}
        onTransitionEnd={(e) => e.target === e.currentTarget && !open && setPresent(false)}
        className={`fixed inset-y-0 right-0 z-40 flex w-full flex-col border-l border-line bg-surface shadow-2xl transition-transform duration-200 ease-out sm:w-[28rem] ${open ? 'translate-x-0' : 'translate-x-full'}`}
      >
        {present && (
          <>
            <div className="flex h-14 shrink-0 items-center justify-between border-b border-line px-4">
              <h2 id={id} className="text-lg font-bold">
                Friends
              </h2>
              <button aria-label="Close friends" className="rounded-md p-2 text-muted hover:bg-raised hover:text-fg" onClick={hide}>
                <X className="size-4" />
              </button>
            </div>
            <div className="flex-1 divide-y divide-line overflow-y-auto overscroll-contain">
              <AddFriend />
              <Requests />
              <FriendList />
              <Suggestions />
              <Blocked />
            </div>
          </>
        )}
      </aside>
    </>
  );
}

function Section({ title, info, children }: { title: string; info?: ReactNode; children: ReactNode }) {
  return (
    <section className="space-y-3 p-4">
      <div className="flex items-center gap-1.5">
        <h3 className="text-sm font-bold">{title}</h3>
        {info && <InfoTip>{info}</InfoTip>}
      </div>
      {children}
    </section>
  );
}

function Avatar({ user }: { user: User }) {
  return user.avatarUrl ? (
    <img src={user.avatarUrl} alt="" className="size-8 shrink-0 rounded-full" />
  ) : (
    <span aria-hidden className="flex size-8 shrink-0 items-center justify-center rounded-full bg-raised font-semibold">
      {user.displayName.slice(0, 1).toUpperCase()}
    </span>
  );
}

/** A person with actions on the right, and more under their name. */
function Row({ user, detail, children, footer }: { user: User; detail?: ReactNode; children?: ReactNode; footer?: ReactNode }) {
  return (
    <li className="py-2.5 text-sm first:pt-0 last:pb-0">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <span className="flex min-w-0 items-center gap-3">
          <Avatar user={user} />
          <span className="min-w-0">
            <span className="block truncate">
              <span className="font-semibold">{user.displayName}</span> <span className="text-muted">@{user.handle}</span>
            </span>
            {detail && <span className="block truncate text-xs text-muted">{detail}</span>}
          </span>
        </span>
        <span className="flex flex-wrap items-center gap-2">{children}</span>
      </div>
      {footer && <div className="mt-2 pl-11">{footer}</div>}
    </li>
  );
}

function Failure({ error }: { error: Error | null }) {
  return error ? <p className="text-sm text-danger">{error.message}</p> : null;
}

function AddFriend() {
  const [input, setInput] = useState('');
  const [handle, setHandle] = useState('');
  const lookup = useLookup(handle);

  function submit(e: FormEvent) {
    e.preventDefault();
    setHandle(input.trim().replace(/^@/, '').toLowerCase());
  }

  return (
    <Section title="Add a friend">
      <form onSubmit={submit} className="flex gap-2">
        <Input
          value={input}
          onChange={(e) => setInput(e.target.value)}
          placeholder="handle"
          aria-label="Handle to look up"
        />
        <Button type="submit" variant="secondary" disabled={!input.trim()}>
          <Search className="size-4" aria-hidden /> Find
        </Button>
      </form>
      {handle !== '' && lookup.data === null && <p className="text-sm text-muted">Nobody has the handle @{handle}.</p>}
      {lookup.error && (
        <p className="text-sm text-muted">
          {lookup.error instanceof ApiError && lookup.error.status === 400 ? 'That is you.' : lookup.error.message}
        </p>
      )}
      {lookup.data && (
        <ul>
          <Row user={lookup.data.user}>
            <RelationActions relation={lookup.data} />
          </Row>
        </ul>
      )}
    </Section>
  );
}

/** What the user can do about someone, given how they stand. */
function RelationActions({ relation }: { relation: UserRelation }) {
  const send = useSendRequest();
  const accept = useAcceptRequest();
  const remove = useRemoveRequest();
  const unblock = useUnblock();
  const id = relation.user.id;
  const error = send.error ?? accept.error ?? remove.error ?? unblock.error;

  return (
    <>
      {relation.relation === 'none' && (
        <Button disabled={send.isPending} onClick={() => send.mutate(id)}>
          Send request
        </Button>
      )}
      {relation.relation === 'outgoing' && (
        <>
          <span className="text-muted">Request sent</span>
          <Button variant="ghost" disabled={remove.isPending} onClick={() => remove.mutate(id)}>
            Cancel
          </Button>
        </>
      )}
      {relation.relation === 'incoming' && (
        <Button disabled={accept.isPending} onClick={() => accept.mutate(id)}>
          Accept request
        </Button>
      )}
      {relation.relation === 'friends' && <span className="text-muted">Friends</span>}
      {relation.relation === 'blocked' && (
        <Button variant="secondary" disabled={unblock.isPending} onClick={() => unblock.mutate(id)}>
          Unblock
        </Button>
      )}
      {error && <span className="w-full text-danger">{error.message}</span>}
    </>
  );
}

function Requests() {
  const friends = useFriends();
  const accept = useAcceptRequest();
  const remove = useRemoveRequest();
  const block = useBlock();
  const incoming = friends.data?.incoming ?? [];
  const outgoing = friends.data?.outgoing ?? [];
  if (incoming.length + outgoing.length === 0) return null;

  return (
    <Section title="Requests">
      {incoming.length > 0 && (
        <ul className="divide-y divide-line" aria-label="Requests to you">
          {incoming.map(({ user, createdAt }) => (
            <Row key={user.id} user={user} detail={`Asked ${new Date(createdAt * 1000).toLocaleDateString()}`}>
              <Button disabled={accept.isPending} onClick={() => accept.mutate(user.id)}>
                Accept
              </Button>
              <Button variant="secondary" disabled={remove.isPending} onClick={() => remove.mutate(user.id)}>
                Decline
              </Button>
              <Button
                variant="ghost"
                disabled={block.isPending}
                onClick={() => confirm(`Block ${user.displayName}? They will not be able to find you or ask again.`) && block.mutate(user.id)}
              >
                Block
              </Button>
            </Row>
          ))}
        </ul>
      )}
      {outgoing.length > 0 && (
        <div className="space-y-2">
          <h4 className="text-xs font-medium text-muted">Sent</h4>
          <ul className="divide-y divide-line" aria-label="Requests you sent">
            {outgoing.map(({ user }) => (
              <Row key={user.id} user={user} detail="Waiting for an answer">
                <Button variant="ghost" disabled={remove.isPending} onClick={() => remove.mutate(user.id)}>
                  Cancel
                </Button>
              </Row>
            ))}
          </ul>
        </div>
      )}
      <Failure error={accept.error ?? remove.error ?? block.error} />
    </Section>
  );
}

function FriendList() {
  const friends = useFriends();
  const live = useFriendsLive();
  const unfriend = useUnfriend();
  const block = useBlock();
  const liveBy = new Map<string, LiveFriend>((live.data ?? []).map((l) => [l.stream.user.id, l]));
  const list = friends.data?.friends ?? [];

  return (
    <Section title="Your friends" info="Choose who can always enter your room (Room), and who can also stream in it (Co-stream).">
      {friends.data && list.length === 0 && <p className="text-sm text-muted">No friends yet. Add someone above.</p>}
      <ul className="divide-y divide-line" aria-label="Friends">
        {list.map(({ user, since }) => {
          const l = liveBy.get(user.id);
          return (
            <Row
              key={user.id}
              user={user}
              footer={<RoomAccess user={user} />}
              detail={
                l ? (
                  <span className="flex items-center gap-1.5">
                    <span className="rounded bg-live px-1 text-[10px] font-bold text-white">
                      {l.stream.state === 'live' ? 'LIVE' : l.stream.state === 'starting' ? 'STARTING' : 'RECONNECTING'}
                    </span>
                    in {l.room.owner ? (l.room.owner.id === user.id ? 'their room' : `${l.room.owner.displayName}'s room`) : 'a Discord room'}
                  </span>
                ) : (
                  `Friends since ${new Date(since * 1000).toLocaleDateString()}`
                )
              }
            >
              {l && (
                <Link to={`/r/${l.room.slug}`} className={buttonClass('primary', 'h-7 gap-1 px-2 text-xs')}>
                  <Play className="size-3 fill-current" aria-hidden /> Watch
                </Link>
              )}
              <FriendMenu user={user}>
                <MenuItem
                  disabled={unfriend.isPending}
                  onClick={() => confirm(`Remove ${user.displayName} from your friends?`) && unfriend.mutate(user.id)}
                >
                  Unfriend
                </MenuItem>
                <MenuItem
                  danger
                  disabled={block.isPending}
                  onClick={() => confirm(`Block ${user.displayName}? This also removes them from your friends.`) && block.mutate(user.id)}
                >
                  Block
                </MenuItem>
              </FriendMenu>
            </Row>
          );
        })}
      </ul>
      <Failure error={unfriend.error ?? block.error} />
    </Section>
  );
}

/** A ⋯ button that opens a menu of the less common actions on a friend. */
function FriendMenu({ user, children }: { user: User; children: ReactNode }) {
  const [open, setOpen] = useState(false);
  const menu = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!open) return;
    const close = (e: MouseEvent) => menu.current?.contains(e.target as Node) || setOpen(false);
    document.addEventListener('mousedown', close);
    return () => document.removeEventListener('mousedown', close);
  }, [open]);

  return (
    <div ref={menu} className="relative">
      <button
        aria-label={`More for ${user.displayName}`}
        aria-expanded={open}
        className="flex size-7 items-center justify-center rounded-md text-muted hover:bg-raised hover:text-fg"
        onClick={() => setOpen((o) => !o)}
      >
        <MoreHorizontal className="size-4" />
      </button>
      {open && (
        <div
          role="menu"
          className="absolute right-0 z-10 mt-1 w-36 rounded-md border border-line bg-surface py-1 shadow-lg"
          onClick={() => setOpen(false)}
        >
          {children}
        </div>
      )}
    </div>
  );
}

function MenuItem({ danger, ...props }: ButtonHTMLAttributes<HTMLButtonElement> & { danger?: boolean }) {
  return (
    <button
      role="menuitem"
      className={`block w-full px-3 py-1.5 text-left text-sm hover:bg-raised disabled:opacity-50 ${danger ? 'text-danger' : ''}`}
      {...props}
    />
  );
}

function Suggestions() {
  const account = useAccount();
  const hasDiscord = account.data?.identities.some((i) => i.provider === 'discord') ?? false;
  const suggestions = useSuggestions(hasDiscord);
  const send = useSendRequest();
  const dismiss = useDismissSuggestion();
  if (!account.data) return null;

  return (
    <Section
      title="People you may know"
      info="CupStream users on your Discord servers. Choose which servers suggest people in Settings."
    >
      {!hasDiscord && (
        <p className="text-sm text-muted">
          <Link to="/settings" className="font-semibold text-accent hover:underline">
            Link Discord
          </Link>{' '}
          to see people from your servers.
        </p>
      )}
      {suggestions.data?.length === 0 && <p className="text-sm text-muted">No suggestions right now.</p>}
      <ul className="divide-y divide-line" aria-label="Suggestions">
        {suggestions.data?.map(({ user, guilds }) => (
          <Row key={user.id} user={user} detail={`On ${guilds.map((g) => g.name).join(', ')}`}>
            <Button className="h-7 px-2 text-xs" disabled={send.isPending} onClick={() => send.mutate(user.id)}>
              Add friend
            </Button>
            <Button variant="ghost" className="h-7 px-2 text-xs" disabled={dismiss.isPending} onClick={() => dismiss.mutate(user.id)}>
              Hide
            </Button>
          </Row>
        ))}
      </ul>
      <Failure error={send.error ?? dismiss.error} />
    </Section>
  );
}

function Blocked() {
  const blocked = useBlocked();
  const unblock = useUnblock();
  if (!blocked.data?.length) return null;

  return (
    <Section title="Blocked" info="They cannot find you by your handle or send you friend requests.">
      <ul className="divide-y divide-line">
        {blocked.data.map((user) => (
          <Row key={user.id} user={user}>
            <Button variant="ghost" className="h-7 px-2 text-xs" disabled={unblock.isPending} onClick={() => unblock.mutate(user.id)}>
              Unblock
            </Button>
          </Row>
        ))}
      </ul>
      <Failure error={unblock.error} />
    </Section>
  );
}
