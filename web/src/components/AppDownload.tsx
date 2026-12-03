import { Copy, Download } from 'lucide-react';
import { useState } from 'react';
import { Button, buttonClass } from './ui';

/** The latest release of the desktop app (.github/workflows/app-release.yml). */
const RELEASE = 'https://github.com/RAdu2005/cupstream/releases/latest/download';
/** CupStream's apt, dnf and pacman repositories, on GitHub Pages. */
const PACKAGES = 'https://radu2005.github.io/cupstream';
/** The key that signs the Linux packages (companion/packaging/cupstream.asc). */
const PACKAGES_KEY = '2B0134C0A16C022B6D88ECBD1FFB72E63B769C9E';

/** Adds CupStream's pacman repository and installs the app; `pacman -Syu` updates it after. */
export const archCommands = [
  `curl -fsSL ${PACKAGES}/cupstream.asc | sudo pacman-key --add -`,
  `sudo pacman-key --lsign-key ${PACKAGES_KEY}`,
  `printf '\\n[cupstream]\\nServer = ${PACKAGES}/arch/$arch\\n' | sudo tee -a /etc/pacman.conf`,
  'sudo pacman -Syu cupstream',
].join('\n');

type DesktopOS = 'Windows' | 'Linux';

export function desktopOS(): DesktopOS | null {
  const ua = navigator.userAgent;
  if (/Windows/.test(ua)) return 'Windows';
  if (/Linux/.test(ua) && !/Android/.test(ua)) return 'Linux';
  return null;
}

/** The app's downloads for this computer's system, or for both when it is neither. */
export function AppDownload() {
  const os = desktopOS();
  const [others, setOthers] = useState(false);
  const shown = (s: DesktopOS) => os === null || os === s || others;
  return (
    <div className="space-y-4">
      {shown('Windows') && <WindowsDownload />}
      {shown('Linux') && <LinuxDownload />}
      {os && !others && (
        <button className="text-sm text-accent hover:underline" onClick={() => setOthers(true)}>
          Not on {os}?
        </button>
      )}
    </div>
  );
}

function WindowsDownload() {
  return (
    <div className="space-y-2">
      <a className={buttonClass()} href={`${RELEASE}/CupStream-setup.exe`}>
        <Download className="size-4" aria-hidden /> Download for Windows
      </a>
      <p className="text-sm text-muted">
        If Windows says it protected your PC, choose <strong>More info</strong>, then <strong>Run anyway</strong>. The app
        updates itself.
      </p>
    </div>
  );
}

function LinuxDownload() {
  return (
    <div className="space-y-2">
      <div className="flex flex-wrap gap-2">
        <a className={buttonClass()} href={`${RELEASE}/cupstream_amd64.deb`}>
          <Download className="size-4" aria-hidden /> Ubuntu, Debian, Mint (.deb)
        </a>
        <a className={buttonClass('secondary')} href={`${RELEASE}/cupstream.x86_64.rpm`}>
          <Download className="size-4" aria-hidden /> Fedora (.rpm)
        </a>
      </div>
      <p className="text-sm text-muted">Open the file to install the app. Your system’s updates keep it up to date.</p>
      <details className="text-sm">
        <summary className="cursor-pointer font-medium">Arch Linux, CachyOS, Manjaro</summary>
        <div className="mt-2 space-y-2">
          <p className="text-muted">
            Run these in a terminal. After that, <code>pacman -Syu</code> updates the app with the rest of your system.
          </p>
          <div className="relative">
            <pre className="overflow-x-auto rounded-md border border-line bg-surface p-3 pr-12 text-xs">{archCommands}</pre>
            <CopyButton text={archCommands} />
          </div>
        </div>
      </details>
    </div>
  );
}

function CopyButton({ text }: { text: string }) {
  const [copied, setCopied] = useState(false);
  return (
    <Button
      variant="ghost"
      className="absolute top-1.5 right-1.5 px-2"
      aria-label="Copy the commands"
      onClick={() => void navigator.clipboard.writeText(text).then(() => setCopied(true))}
    >
      <Copy className="size-4" aria-hidden />
      {copied && <span className="text-xs">Copied</span>}
    </Button>
  );
}
