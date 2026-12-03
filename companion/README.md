# CupStream desktop (companion)

The desktop app's Rust workspace. For now it holds the media pipeline and a command-line prototype; the Tauri app (overview 6.2) will be built on the same crates.

| Crate | What |
|---|---|
| `client/` | The CupStream API as the app uses it: signing in through the system browser (loopback redirect with PKCE), starting and ending streams. |
| `media/` | Capture (xdg-desktop-portal and PipeWire on Wayland, `ximagesrc` on X11, `d3d11screencapturesrc` on Windows), encoder choice with fallbacks, audio without Discord, publishing with `whipclientsink` and a WHEP check. `whipclientsink` and `whepclientsrc` are compiled in from `gst-plugin-webrtc`, so only the system's standard GStreamer plugins are needed. |
| `cli/` | `cupstream-cli`, the prototype. |
| `app/` | The Tauri 2 app: `src-tauri/` (Rust: tray, sign-in, realtime, going live) and `src/` (the window, React, reusing the website's components). |

## Building

Rust is pinned in `mise.toml` here (`mise install` in this directory). The system needs GStreamer 1.24 or later with its development files and the base, good, bad and ugly plugins; on Linux also the PipeWire development files and libclang.

- Arch: `gstreamer gst-plugins-{base,good,bad,ugly} gst-plugin-pipewire gst-plugin-va gst-libav pipewire clang`
- Ubuntu 24.04: see the packages in `.github/workflows/companion.yml`
- Windows: the GStreamer MSVC x86_64 installer from gstreamer.freedesktop.org (full installation, which includes the development files), with `PKG_CONFIG_PATH` set to its `lib\pkgconfig` and its `bin` on `PATH`

```sh
cargo build --release --bin cupstream-cli
```

## Using the prototype

```sh
cupstream-cli encoders                       # which encoders work on this machine
cupstream-cli audio                          # which applications' audio would be captured
cupstream-cli --server http://localhost:5173 sign-in
cupstream-cli --server http://localhost:5173 publish            # your screen, best encoder, audio except Discord
cupstream-cli --server http://localhost:5173 publish --stream-key <key> --source test --audio test
cupstream-cli --server http://localhost:5173 watch --room <slug>  # decode what is live there
```

`publish` options: `--source portal|x11|x11:<xid>|monitor:<n>|window:<hwnd>|test`, `--encoder <element>`, `--codec h264|av1`, `--bitrate <kbit/s>` (default: automatic, as in the app), `--fps`, `--height`, `--audio except-discord|all|app:<name>|test|none`, `--room <slug>`, `--replace`, `--pick` (ask for the screen again instead of reusing the portal's last choice), `--duration <s>`, and `--change-after <s>` with `--change-source`, `--change-height` (0 for the source's size) and `--change-fps` to change them while live, as the app's *Change screen* and quality picker do. `publish` reconnects like the app when the connection drops, and stops on other errors. `watch` lists every size it decoded. The app session token and the portal's restore token are kept in `~/.config/cupstream-cli/` (`%APPDATA%\cupstream-cli` on Windows); the app proper will keep its token in the system keychain.

## The app

```sh
cd app && npm ci
CUPSTREAM_SERVER=http://localhost:5173 npm run tauri dev   # against `make dev`
npm run tauri build -- --bundles deb,rpm                   # on Windows: see the bundle below
```

On Windows, the installer ships its own trimmed GStreamer runtime; build it before `tauri build`, from a GStreamer MSVC installation and the CLI (whose imports are the app's):

```powershell
cargo build --bin cupstream-cli
scripts\gstreamer-patched-plugins.ps1 -Version 1.28.8 -Out gstreamer-patched
scripts\gstreamer-bundle.ps1 -GstRoot C:\gstreamer -Exe target\debug\cupstream-cli.exe -Out app\src-tauri\gstreamer -Patched gstreamer-patched
cd app; npx tauri build --bundles nsis --config src-tauri/gstreamer-bundle.conf.json
```

One plugin ships patched: `gstreamer-patched-plugins.ps1` downloads the gst-plugins-bad release of the installed GStreamer's version (its checksum is pinned in the script), applies `scripts/gstreamer-patches/*.patch` and builds only the `d3d11` plugin with meson (about two minutes; it needs Python 3, the MSVC build tools and the installation's development files). The patch lets Windows.Graphics.Capture deliver a frame every 8 ms instead of its default 16.7 ms, rounded up to whole refreshes, which held the capture at about 55 frames a second on a 165 Hz screen and 48 on a 144 Hz one. CI caches the built plugin by GStreamer version and the hash of the patches and the script, so it is only built again when one of them changes. Moving to another GStreamer version means adding its tarball's checksum to the script and checking that the patches still apply.

The script copies the plugins in `scripts/gstreamer-plugins.txt` and, following their imports with `dumpbin`, exactly the DLLs they and the app need. `gstreamer-bundle.conf.json`, passed only to that build (so other builds don't need the bundle), installs the DLLs next to `cupstream-app.exe` and the plugins in `gstreamer-1.0\`. At startup, `cupstream_media::use_bundled_gstreamer()` points GStreamer at that directory only, with its own registry in `%LOCALAPPDATA%\CupStream`, so a GStreamer installed system-wide is ignored (a full one also hangs while scanning its plugins). Windows looks for DLLs in the program's directory first, so a GStreamer on `PATH` cannot be loaded instead. `cupstream-cli check` lists the elements the app uses and fails if one is missing; copied into the installation directory, it tests the bundle. A new element needs its plugin added to the list.

Linux also needs the WebKitGTK 4.1, AppIndicator and librsvg development files (Arch: `webkit2gtk-4.1 libayatana-appindicator librsvg`). `CUPSTREAM_SERVER` only sets the server on the first run; afterwards it is in the app's settings.

- **Sign-in** opens the website in the browser (`/app/authorize`); the app session token is kept in the system keychain (Secret Service, Windows Credential Manager).
- **Going live** asks the server for a stream (in the room chosen in the window, see [Choosing the room](../docs/desktop-app.md#choosing-the-room), or following the start mode when the server cannot list the rooms; when no Discord room is possible, or the user is live elsewhere, the window asks first), publishes, and copies the room link. If the connection drops, it publishes again to the same stream a few times before giving up; an attempt counts once the server receives the stream. `whipclientsink` says nothing when its session dies, so `media/src/publish.rs` (`watch_session`) watches it: the session being removed (the connection failed, or the server ended it) or no RTCP from the server for 5 s, or none within 15 s of starting (MediaMTX reports every second; ICE alone notices after about 30 s, past the server's 15 s grace) is posted as an error from the sink. The old session is dropped without the WHIP `DELETE`, which the server would take for the end of the stream; the next `POST` replaces it.
- **Realtime:** while running, the app keeps the realtime WebSocket open, so the website lists it (`apps`) and can ask it to go live (`goLive`). While live it follows its room and applies the server's `bitrateTarget` as a ceiling on the chosen bitrate.
- **Tray** (Go live / Stop, Copy room link, Open, Quit); closing the window keeps the app running. **Hotkey** (default Ctrl+Shift+F9) starts and stops; it does not work on Wayland yet. **`cupstream://go-live?room=<slug>`** starts going live; any other `cupstream://` link opens the window.

## How it works

- **Capture and encoding are decoupled on Linux** (`media/src/frames.rs`), like OBS's PipeWire capture: the capture is a pipeline of its own ending in an appsink that keeps only the newest frame, and a frame-clock thread pushes that frame into the publishing pipeline (an appsrc) at the stream's frame rate with fresh timestamps. The compositor has few buffers (KWin: 4), so frames are copied out of them at once: on the GPU with `vapostproc` for VA-API and with OpenGL for NVENC, by `pipewiresrc always-copy` for encoders that take system memory. For VA-API the copy is a VA surface, already converted to the encoders' NV12, and both pipelines are given one VA display (`media/src/va.rs`), so the publishing pipeline takes the surface as it is; a DMA-BUF copy would be no copy at all with KWin (its caps match the compositor's, so `vapostproc` passes the frame through) and is refused to an appsink by GStreamer 1.28. For NVENC the copy is a GL texture, and both pipelines are given one GL display and a context to share (`media/src/gl.rs`), so frames never leave the GPU between them (NVIDIA's textures are tiled, which GStreamer does not export as DMA-BUF). The publishing pipeline runs with latency 0: otherwise `whipclientsink`'s clock sync holds each frame for the latency the elements report (~50 ms) and the leaky queue before the encoder drops the rest, giving ~30 fps from a 60 fps capture.
- **Low-quality version** (`media/src/low.rs`): a second encode of the same capture, from tees after the capture and after Opus, published as its own WHIP session, with the stream's hardware encoder or else x264 or OpenH264; see [docs/desktop-app.md](../docs/desktop-app.md#low-quality-version).

- **Encoding** happens before `whipclientsink`, which only packetizes and sends. Each platform has a list of encoders in order of preference (`media/src/encoder.rs`); the first whose element exists and that encodes a test frame is used. The app keeps the result of checking them all ([docs/desktop-app.md](../docs/desktop-app.md#which-encoders-work)). Settings: H.264 High without B-frames (Main or Constrained Baseline where the encoder has no High; the low-quality version always Constrained Baseline, which every WebRTC endpoint decodes), constant bitrate that can change while live (OpenH264, which otherwise exceeds it many times over on busy content, skips frames to keep it), a 4-second keyframe interval. Viewers' keyframe requests (PLI) reach the encoder, so a joining viewer does not wait for it. AV1 is hardware only.
- **No STUN and no UPnP** in the WebRTC sessions (stream, low-quality version, `watch`): they always connect out to MediaMTX, which answers with its own candidates. libnice's UPnP would ask the router for a port mapping per local address and session; a router that refuses some (miniupnpd's secure mode, for Tailscale's or Docker's addresses) is asked again at once, without end, which cost a quarter of a core per session, and every session waited 200 ms for it before sending its offer.
- **Audio without Discord on Linux** works like venmic: a virtual PipeWire source (`cupstream-audio-<pid>`) that the app records from, and a PipeWire client that links every application's output into it except Discord's. A stream is only linked once its full properties are known; Discord is recognised by the stream's application properties and by its process (Discord's voice engine plays as "WEBRTC VoiceEngine"). Applications keep playing to the speakers as before. Without PipeWire, all system audio is captured, with a warning.
- **Audio without Discord on Windows** uses WASAPI process loopback (`wasapi2src loopback-mode=exclude-process-tree`) with Discord's root process. It needs Windows build 20348 or later; older versions capture all system audio, with a warning. Only one process tree can be left out, and only if Discord is already running when the stream starts.
