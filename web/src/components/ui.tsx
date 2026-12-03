import clsx from 'clsx';
import { useId, useRef, type ButtonHTMLAttributes, type HTMLAttributes, type InputHTMLAttributes, type ReactNode } from 'react';

type ButtonProps = ButtonHTMLAttributes<HTMLButtonElement> & {
  variant?: 'primary' | 'secondary' | 'ghost';
};

/** A button's look, also for links that act as buttons. */
export function buttonClass(variant: ButtonProps['variant'] = 'primary', className?: string) {
  return clsx(
    'inline-flex h-9 items-center justify-center gap-2 rounded-md px-4 text-sm font-semibold transition-colors disabled:cursor-not-allowed disabled:opacity-50',
    variant === 'primary' && 'bg-accent-strong text-white hover:bg-accent',
    variant === 'secondary' && 'bg-raised text-fg hover:bg-line',
    variant === 'ghost' && 'text-muted hover:bg-raised hover:text-fg',
    className,
  );
}

export function Button({ variant = 'primary', className, type = 'button', ...props }: ButtonProps) {
  return <button type={type} className={buttonClass(variant, className)} {...props} />;
}

export function Input({ className, ...props }: InputHTMLAttributes<HTMLInputElement>) {
  return (
    <input
      className={clsx(
        'h-9 w-full rounded-md border border-line bg-bg px-3 text-sm placeholder:text-muted focus:border-accent focus:outline-none',
        className,
      )}
      {...props}
    />
  );
}

export function Card({ className, ...props }: HTMLAttributes<HTMLDivElement>) {
  return <div className={clsx('rounded-xl border border-line bg-surface p-6', className)} {...props} />;
}

/**
 * An (i) that shows a short explanation on hover, focus or tap. Not inside a
 * <label>: its button would take the label from the control.
 */
export function InfoTip({ children }: { children: ReactNode }) {
  const id = useId();
  const tip = useRef<HTMLSpanElement>(null);

  // Shown by CSS; moved sideways when it would leave the window.
  function place() {
    const el = tip.current;
    if (!el) return;
    el.style.translate = '';
    const r = el.getBoundingClientRect();
    const right = document.documentElement.clientWidth - 8;
    if (r.right > right) el.style.translate = `${Math.max(8 - r.left, right - r.right)}px`;
    else if (r.left < 8) el.style.translate = `${8 - r.left}px`;
  }

  return (
    <span className="group/tip relative inline-flex" onPointerEnter={place} onFocus={place}>
      <button
        type="button"
        aria-label="More information"
        aria-describedby={id}
        className="rounded-full text-muted transition-colors hover:text-fg focus-visible:text-fg"
      >
        {/* Inline rather than lucide's Info: the app shares this file without lucide. */}
        <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" className="size-4" aria-hidden>
          <circle cx="8" cy="8" r="6.25" />
          <path d="M8 7.25v3.5" strokeLinecap="round" />
          <circle cx="8" cy="5" r="0.4" fill="currentColor" />
        </svg>
      </button>
      {/* Hidden rather than invisible, so it does not widen the page while closed. */}
      <span
        ref={tip}
        role="tooltip"
        id={id}
        className="absolute top-full -left-2 z-50 mt-2 hidden w-max max-w-[min(16rem,calc(100vw-1rem))] rounded-lg border border-line bg-raised px-3 py-2 text-xs leading-relaxed font-normal text-fg shadow-xl shadow-black/40 transition-[opacity,display] transition-discrete duration-150 group-focus-within/tip:block group-hover/tip:block starting:opacity-0"
      >
        {children}
      </span>
    </span>
  );
}

/**
 * A labelled form control. With `info`, the label names the control by
 * `htmlFor`, so the control needs that id.
 */
export function Field({ label, info, htmlFor, children }: { label: string; info?: ReactNode; htmlFor?: string; children: ReactNode }) {
  if (!info) {
    return (
      <label className="block space-y-1.5">
        <span className="block text-sm font-medium">{label}</span>
        {children}
      </label>
    );
  }
  return (
    <div className="space-y-1.5">
      <div className="flex items-center gap-1.5">
        <label htmlFor={htmlFor} className="text-sm font-medium">
          {label}
        </label>
        <InfoTip>{info}</InfoTip>
      </div>
      {children}
    </div>
  );
}
