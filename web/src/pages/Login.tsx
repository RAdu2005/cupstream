import clsx from 'clsx';
import { LayoutGrid, Link2, MonitorUp, Zap } from 'lucide-react';
import { useState, type FormEvent } from 'react';
import { Navigate, useNavigate, useSearchParams } from 'react-router';
import { useAuthProviders, useDevLogin, useMe } from '@/api/auth';
import type { AuthProvider } from '@/api/types.gen';
import { DiscordIcon, GoogleIcon } from '@/components/BrandIcons';
import { Button, Card, Input } from '@/components/ui';
import { oauthErrors, providerLabel } from '@/lib/labels';

/** Keeps redirects on this site. */
export function safeNext(next: string | null): string {
  return next && next.startsWith('/') && !next.startsWith('//') ? next : '/';
}

const features = [
  {
    icon: Zap,
    title: 'Almost no delay',
    text: 'Video travels over WebRTC, so your friends see what you do within a moment of you doing it.',
  },
  {
    icon: MonitorUp,
    title: 'Go live in a few clicks',
    text: 'Share a screen, a window or a tab straight from your browser, or stream from OBS. A desktop app for Windows and Linux is on the way.',
  },
  {
    icon: LayoutGrid,
    title: 'Everyone in one room',
    text: 'Several people can be live at once. Watch one stream or a few side by side, with chat next to them.',
  },
  {
    icon: Link2,
    title: 'You choose who watches',
    text: 'Your room has its own link. Invite people one by one, let your friends in, or open it to anyone who has the link.',
  },
];

/**
 * The landing page and the sign-in page in one: what CupStream is, next to
 * the ways to sign in. Signed-out visitors see it at / and at /login, where
 * other pages and failed OAuth sign-ins send them with ?next= and ?error=.
 */
export function Login() {
  const me = useMe();
  const [params] = useSearchParams();
  const next = safeNext(params.get('next'));

  if (me.data) return <Navigate to={next} replace />;

  return (
    <div className="relative flex-1 overflow-hidden">
      <div
        aria-hidden
        className="pointer-events-none absolute inset-x-0 top-0 h-[36rem] bg-[radial-gradient(48rem_26rem_at_75%_0%,rgb(145_71_255/0.2),transparent)]"
      />
      <div className="relative mx-auto grid w-full max-w-6xl gap-x-16 gap-y-10 px-4 py-10 sm:px-8 sm:py-16 lg:grid-cols-[1fr_22rem] lg:grid-rows-[auto_1fr] lg:items-start">
        <section className="space-y-5">
          <h1 className="text-4xl font-bold tracking-tight text-balance sm:text-5xl">
            Go live for <span className="text-accent">your friends</span>
          </h1>
          <p className="max-w-xl text-lg text-pretty text-muted">
            Share your screen or a game, and everyone you invite watches together in your room. No setup for viewers:
            they open a link.
          </p>
        </section>

        <SignInCard next={next} error={params.get('error')} className="lg:col-start-2 lg:row-span-2 lg:row-start-1" />

        <section aria-label="What CupStream does" className="space-y-8">
          <ul className="grid gap-x-8 gap-y-7 sm:grid-cols-2">
            {features.map((f) => (
              <li key={f.title} className="flex gap-3">
                <span className="flex size-9 shrink-0 items-center justify-center rounded-lg bg-accent-strong/15 text-accent">
                  <f.icon className="size-4.5" aria-hidden />
                </span>
                <div className="space-y-1">
                  <h2 className="font-semibold">{f.title}</h2>
                  <p className="text-sm text-muted">{f.text}</p>
                </div>
              </li>
            ))}
          </ul>
          <p className="flex items-start gap-3 border-t border-line pt-6 text-sm text-muted">
            <DiscordIcon className="mt-0.5 size-4 shrink-0" />
            <span>
              <span className="font-semibold text-fg">On Discord too.</span> With the CupStream bot on your server,
              every voice channel gets a room for the people in it.
            </span>
          </p>
        </section>
      </div>
    </div>
  );
}

const providerStyle: Record<Exclude<AuthProvider, 'dev'>, string> = {
  google: 'bg-white text-black hover:bg-white/90',
  discord: 'bg-[#5865f2] text-white hover:bg-[#4752c4]',
};
const providerIcon = { google: GoogleIcon, discord: DiscordIcon };

function SignInCard({ next, error, className }: { next: string; error: string | null; className?: string }) {
  const providers = useAuthProviders();
  const list = providers.data?.providers ?? [];
  const oauth = list.filter((p): p is Exclude<AuthProvider, 'dev'> => p !== 'dev');
  return (
    <Card className={clsx('space-y-5 shadow-2xl shadow-black/40', className)}>
      <div className="space-y-1">
        <h2 className="text-xl font-bold">{next === '/' ? 'Sign in to CupStream' : 'Sign in to continue'}</h2>
        <p className="text-sm text-muted">Use an account you already have. CupStream never sees your password.</p>
      </div>
      {error && <p className="rounded-md bg-danger/10 p-3 text-sm text-danger">{oauthErrors[error] ?? oauthErrors.internal}</p>}
      {providers.isPending ? null : list.length === 0 ? (
        <p className="text-sm text-muted">No sign-in methods are configured on this server.</p>
      ) : (
        <div className="space-y-3">
          {oauth.map((p) => {
            const Icon = providerIcon[p];
            return (
              <a
                key={p}
                href={`/api/auth/${p}/start?next=${encodeURIComponent(next)}`}
                className={clsx(
                  'flex h-11 w-full items-center justify-center gap-2.5 rounded-md text-sm font-semibold transition-colors',
                  providerStyle[p],
                )}
              >
                <Icon className="size-5" />
                Continue with {providerLabel[p]}
              </a>
            );
          })}
          {oauth.includes('discord') && (
            <p className="text-xs text-muted">
              Rooms for Discord voice channels need a Discord sign-in.
              {oauth.length > 1 && ' You can link the other account later, in Settings.'}
            </p>
          )}
          {list.includes('dev') && <DevLoginForm next={next} bordered={oauth.length > 0} />}
        </div>
      )}
    </Card>
  );
}

function DevLoginForm({ next, bordered }: { next: string; bordered: boolean }) {
  const [handle, setHandle] = useState('');
  const login = useDevLogin();
  const navigate = useNavigate();

  function submit(e: FormEvent) {
    e.preventDefault();
    login.mutate({ handle }, { onSuccess: () => navigate(next) });
  }

  return (
    <form onSubmit={submit} className={clsx('space-y-3', bordered && 'border-t border-line pt-4')}>
      <label className="block space-y-1.5">
        <span className="text-sm font-medium">Development login</span>
        <Input
          value={handle}
          onChange={(e) => setHandle(e.target.value)}
          placeholder="handle, e.g. alice"
          autoComplete="off"
          required
        />
      </label>
      {login.error && <p className="text-sm text-danger">{login.error.message}</p>}
      <Button type="submit" className="w-full" disabled={login.isPending || handle.trim() === ''}>
        Sign in as {handle.trim() || '…'}
      </Button>
      <p className="text-xs text-muted">Only available on local development servers. No password needed.</p>
    </form>
  );
}
