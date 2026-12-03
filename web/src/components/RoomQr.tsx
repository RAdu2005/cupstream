import { Copy, QrCode } from 'lucide-react';
import { useMemo, useState } from 'react';
import { encode } from 'uqr';
import type { Room } from '@/api/types.gen';
import { Dialog } from './Dialog';
import { Button } from './ui';

/** A button that shows the room's link as a large QR code, to open it on a phone. */
export function RoomQrButton({ room }: { room: Room }) {
  const [open, setOpen] = useState(false);
  const [copied, setCopied] = useState(false);
  const url = `${window.location.origin}/r/${room.slug}`;
  return (
    <>
      <Button variant="ghost" className="h-8 px-2" aria-label="Show QR code" title="QR code" onClick={() => setOpen(true)}>
        <QrCode className="size-4" />
      </Button>
      {open && (
        <Dialog title="Open this room on another device" onClose={() => setOpen(false)}>
          <QrCodeImage text={url} label={`QR code of ${url}`} />
          <div className="flex items-center justify-center gap-2 text-sm">
            <code className="truncate text-xs text-muted">{url}</code>
            <button
              aria-label="Copy room link"
              className="text-muted hover:text-fg"
              onClick={() => void navigator.clipboard.writeText(url).then(() => setCopied(true))}
            >
              <Copy className="size-3.5" />
            </button>
            {copied && <span className="text-xs text-muted">Copied</span>}
          </div>
          {room.visibility === 'invite_only' && (
            <p className="text-center text-sm text-muted">This room is invite only: others also need an invite link.</p>
          )}
        </Dialog>
      )}
    </>
  );
}

/** Black modules on white with a quiet zone, whatever the theme, so every scanner reads it. */
function QrCodeImage({ text, label }: { text: string; label: string }) {
  const { size, path } = useMemo(() => {
    const qr = encode(text, { ecc: 'M', border: 2 });
    let d = '';
    qr.data.forEach((row, y) => row.forEach((dark, x) => dark && (d += `M${x} ${y}h1v1h-1z`)));
    return { size: qr.size, path: d };
  }, [text]);
  return (
    <svg
      role="img"
      aria-label={label}
      viewBox={`0 0 ${size} ${size}`}
      shapeRendering="crispEdges"
      className="mx-auto aspect-square w-full max-w-[min(100%,60vh)] rounded-lg bg-white"
    >
      <path d={path} fill="#000" />
    </svg>
  );
}
