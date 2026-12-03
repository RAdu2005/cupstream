//! The CupStream desktop app: a tray app that goes live in one click,
//! with audio that leaves out Discord (overview 6.2). The media pipeline is
//! cupstream-media's; this crate adds the window, tray, sign-in, the
//! realtime connection, the global hotkey and cupstream:// links.

mod encoders;
mod keychain;
mod realtime;
mod settings;
mod update;

use cupstream_client::{
    Account, ApiError, Client, Destination, SignIn, StartOptions, StreamRooms, User,
};
use cupstream_media::capture::{self, VideoSource};
use cupstream_media::encoder::{self, Candidate, Codec};
use cupstream_media::low::{LowSettings, LowState};
use cupstream_media::{audio, publish};
use encoders::Checked;
use serde::Serialize;
use settings::{RoomChoice, Settings};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, State, WindowEvent};
use tauri_plugin_clipboard_manager::ClipboardExt;
use tauri_plugin_deep_link::DeepLinkExt;
use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};
use tauri_plugin_opener::OpenerExt;
use tokio::sync::mpsc;

/// Opus's share of the stream's bitrate, left out of the server's target.
const AUDIO_KBPS: u32 = 128;
/// The lowest video bitrate the server's target can push the encoder to.
const MIN_VIDEO_KBPS: u32 = 500;

/// What the window shows. Sent as the "status" event whenever it changes.
#[derive(Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub user: Option<User>,
    /// Going live first shows the app's own picker of screens and windows
    /// (Windows; on Linux the system's dialog asks).
    pub picker: bool,
    /// What is shared can be chosen, and changed while live (the picker or
    /// the system's dialog; not on X11, which shares the whole screen).
    pub choose_source: bool,
    /// "idle", "signingIn", "starting", "live" or "reconnecting".
    pub phase: &'static str,
    pub room_url: Option<String>,
    pub encoder: Option<String>,
    /// The video bitrate in use, in kbit/s, and whether the server's
    /// target is lowering it.
    pub bitrate_kbps: Option<u32>,
    pub limited: bool,
    /// The low-quality version, while live.
    pub low: Option<LowView>,
    pub warnings: Vec<String>,
    pub audio: Vec<AudioStream>,
    pub error: Option<String>,
    /// Why the hotkey does not work, if it does not.
    pub hotkey_error: Option<String>,
    /// A newer release of the app, when there is one.
    pub update: Option<update::UpdateView>,
}

/// The low-quality version as the window shows it.
#[derive(Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LowView {
    /// "off", "waiting", "live", "retrying" or "failed".
    pub state: &'static str,
    /// The encoder, the reason it is off, or why it failed.
    pub detail: String,
}

impl LowView {
    /// `offered`: the server takes a low-quality version of this stream.
    fn of(publisher: &publish::Publisher, offered: bool) -> Self {
        let off = |detail: &str| LowView {
            state: "off",
            detail: detail.into(),
        };
        match publisher.low_state() {
            None if offered => off("turned off in Settings"),
            None => off("the server does not take one"),
            Some(LowState::Waiting) => LowView {
                state: "waiting",
                detail: String::new(),
            },
            Some(LowState::Live { encoder }) => LowView {
                state: "live",
                detail: encoder,
            },
            Some(LowState::Retrying { reason }) => LowView {
                state: "retrying",
                detail: reason,
            },
            Some(LowState::Failed { reason }) => LowView {
                state: "failed",
                detail: reason,
            },
        }
    }
}

#[derive(Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AudioStream {
    pub name: String,
    pub captured: bool,
}

/// An error for the window: a machine-readable code it can act on
/// ("already_live" asks to end the other stream, "discord_unavailable"
/// offers the link room) and a message.
#[derive(Debug, Serialize)]
pub struct CmdError {
    code: String,
    message: String,
}

impl From<anyhow::Error> for CmdError {
    fn from(e: anyhow::Error) -> Self {
        match e.downcast_ref::<ApiError>() {
            Some(api) => CmdError {
                code: api.code.clone(),
                message: api.error.clone(),
            },
            None => CmdError {
                code: "error".into(),
                message: format!("{e:#}"),
            },
        }
    }
}

type CmdResult<T> = Result<T, CmdError>;

struct Live {
    publisher: publish::Publisher,
    dest: Destination,
    client: Client,
    /// What is shared, to capture it again after the connection dropped.
    source: VideoSource,
    /// The bitrate the user typed; None: automatic.
    chosen: Option<u32>,
    /// The bitrate to encode at: the user's, or the automatic one for the
    /// size and frame rate encoded. The server's target only lowers it.
    bitrate: u32,
    /// The server's last target for the stream, in bit/s (0: none).
    target: u64,
    /// The video bitrate the encoder was last given.
    applied: u32,
    generation: u64,
}

impl Live {
    /// The video bitrate to encode at: `bitrate`, lowered to the server's
    /// target minus audio.
    fn video_kbps(&self) -> u32 {
        if self.target == 0 {
            return self.bitrate;
        }
        let target = (self.target / 1000).saturating_sub(AUDIO_KBPS as u64) as u32;
        self.bitrate.min(target.max(MIN_VIDEO_KBPS))
    }

    /// Follows what is encoded now: an automatic bitrate is recomputed
    /// once the first frame fixed the size, and again when another source
    /// or quality changes it. Gives the encoder the result when it changed;
    /// returns it, and whether the server's target is lowering it.
    fn apply_bitrate(&mut self) -> (u32, bool) {
        if let Some(kbps) = self.chosen {
            self.bitrate = kbps;
        } else if let Some(kbps) = self.publisher.auto_bitrate() {
            if kbps != self.bitrate {
                tracing::info!(
                    "automatic bitrate {kbps} kbit/s for {:?}",
                    self.publisher.encoded_size()
                );
            }
            self.bitrate = kbps;
        }
        let kbps = self.video_kbps();
        if kbps != self.applied {
            self.publisher.set_bitrate(kbps);
            self.applied = kbps;
        }
        (kbps, kbps < self.bitrate)
    }
}

/// What going live opens before it publishes.
struct Prepared {
    encoder: &'static Candidate,
    capture: capture::Capture,
    audio: Option<audio::AudioCapture>,
}

/// What a go-live the server answered with a question (stream to the link
/// room, end the stream live elsewhere) opened: the answer goes live with
/// it rather than asking what to share again.
struct Held {
    since: Instant,
    room: Option<String>,
    settings: Settings,
    prepared: Prepared,
    warnings: Vec<String>,
    source: VideoSource,
}

/// How long a capture is held for the answer. Holding the system's
/// screen-sharing session keeps its indicator on.
const HOLD: Duration = Duration::from_secs(60);

/// Whether the server's refusal is a question for the user (see
/// `CmdError`), which a go-live with `link_fallback` or `replace` answers.
fn asks_user(e: &anyhow::Error) -> bool {
    e.downcast_ref::<ApiError>()
        .is_some_and(|a| matches!(a.code.as_str(), "discord_unavailable" | "already_live"))
}

/// The source to open `capture`'s choice again without asking: the
/// portal's restore token, valid while the app runs.
fn reopen(source: VideoSource, capture: &capture::Capture) -> VideoSource {
    #[cfg(target_os = "linux")]
    if let VideoSource::Portal { remember, .. } = source {
        return VideoSource::Portal {
            restore_token: capture.restore_token.clone(),
            remember,
        };
    }
    let _ = capture;
    source
}

/// Whether there is a choice of what to share (see `Status::choose_source`).
fn can_choose_source() -> bool {
    #[cfg(target_os = "linux")]
    let portal = matches!(capture::default_source(), VideoSource::Portal { .. });
    #[cfg(not(target_os = "linux"))]
    let portal = false;
    cfg!(windows) || portal
}

fn idle_status() -> Status {
    Status {
        phase: "idle",
        picker: cfg!(windows),
        choose_source: can_choose_source(),
        ..Default::default()
    }
}

fn publish(
    p: Prepared,
    settings: &Settings,
    dest: &Destination,
) -> anyhow::Result<publish::Publisher> {
    let video = publish::VideoSettings {
        bitrate_kbps: settings.bitrate(),
        fps: settings.preset.fps(),
        height: settings.preset.height(),
        keyframe_secs: 4,
    };
    let endpoint = publish::Endpoint {
        url: dest.whip_url.clone(),
        token: dest.token.clone(),
    };
    let low = (dest.low_quality && settings.low_quality).then(|| {
        LowSettings::for_stream(
            publish::Endpoint {
                url: dest.low_whip_url(),
                token: dest.token.clone(),
            },
            settings.preset.height(),
        )
    });
    let publisher = publish::Publisher::new(p.capture, p.audio, p.encoder, video, &endpoint, low)?;
    publisher.start()?;
    Ok(publisher)
}

pub struct Core {
    app: AppHandle,
    settings_path: PathBuf,
    settings: Mutex<Settings>,
    session: Mutex<Option<(String, User)>>,
    live: Mutex<Option<Live>>,
    /// The capture opened for a go-live that awaits the user's answer.
    held: Mutex<Option<Held>>,
    status: Mutex<Status>,
    realtime: Mutex<Option<realtime::Realtime>>,
    events: mpsc::UnboundedSender<realtime::Event>,
    /// Going live and stopping run one at a time.
    op: tokio::sync::Mutex<u64>,
    /// The chosen encoder, by codec and setting, so it is probed once.
    encoder: Mutex<Option<(String, &'static Candidate)>>,
    /// Which encoders work here (see `encoders`), kept in this file.
    encoders_path: PathBuf,
    encoder_check: Mutex<EncoderCheck>,
    toggle_item: Mutex<Option<MenuItem<tauri::Wry>>>,
    /// The newer release found by the last check.
    update: Mutex<Option<update::Found>>,
}

/// Where the check of the encoders stands.
#[derive(Default)]
struct EncoderCheck {
    result: Option<Checked>,
    /// A check, or the reading of the saved one, is under way.
    busy: bool,
    /// Encoders are being probed, which takes seconds.
    probing: bool,
}

/// Why going live sends H.264 when AV1 is chosen.
const NO_AV1: &str = "This computer cannot encode AV1, so it sends H.264.";

fn device_name() -> String {
    let host = std::env::var("COMPUTERNAME")
        .ok()
        .or_else(|| {
            std::fs::read_to_string("/etc/hostname")
                .ok()
                .map(|s| s.trim().to_owned())
        })
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| "this computer".into());
    format!("CupStream app on {host}")
}

impl Core {
    fn settings(&self) -> Settings {
        self.settings.lock().unwrap().clone()
    }

    fn update_status(&self, f: impl FnOnce(&mut Status)) {
        let status = {
            let mut s = self.status.lock().unwrap();
            f(&mut s);
            s.clone()
        };
        if let Some(item) = self.toggle_item.lock().unwrap().as_ref() {
            let _ = item.set_text(if matches!(status.phase, "live" | "reconnecting") {
                "Stop live"
            } else {
                "Go live"
            });
            let _ = item.set_enabled(status.user.is_some() && status.phase != "starting");
        }
        let _ = self.app.emit("status", status);
    }

    /// The slug of the room chosen in the window, looked up now so that the
    /// voice channel's room is the current one. None, when the server cannot
    /// say, leaves it to the start mode.
    async fn chosen_room(&self) -> Option<String> {
        let rooms = match self.client() {
            Ok(client) => client.stream_rooms().await,
            Err(e) => Err(e),
        };
        let rooms = match rooms {
            Ok(rooms) => rooms,
            Err(e) => {
                tracing::warn!("listing the rooms to stream in: {e:#}");
                return None;
            }
        };
        let room = match self.settings().room {
            RoomChoice::Mine => None,
            RoomChoice::Voice => rooms.voice,
            RoomChoice::Room { slug } => rooms.others.into_iter().find(|r| r.slug == slug),
        };
        Some(room.unwrap_or(rooms.own).slug)
    }

    fn client(&self) -> anyhow::Result<Client> {
        let token = self
            .session
            .lock()
            .unwrap()
            .as_ref()
            .map(|(t, _)| t.clone());
        Client::new(&self.settings().server, token)
    }

    fn show_window(&self) {
        if let Some(w) = self.app.get_webview_window("main") {
            let _ = w.show();
            let _ = w.unminimize();
            let _ = w.set_focus();
        }
    }

    /// Something outside the window (the website, a cupstream:// link, the
    /// hotkey) asks to go live: the window does it, because it may need to
    /// ask the user something first.
    fn request_go_live(&self, room: Option<String>) {
        self.show_window();
        let _ = self.app.emit("go-live-request", room);
    }

    /// Signs in with a token: checks it, starts the realtime connection.
    async fn activate(&self, token: String) -> anyhow::Result<()> {
        let server = self.settings().server;
        let user = Client::new(&server, Some(token.clone()))?.me().await?;
        *self.session.lock().unwrap() = Some((token.clone(), user.clone()));
        let rt = realtime::Realtime::start(&url::Url::parse(&server)?, token, self.events.clone());
        *self.realtime.lock().unwrap() = Some(rt);
        self.update_status(|s| {
            s.user = Some(user);
            s.error = None;
        });
        Ok(())
    }

    async fn restore_session(&self) {
        let server = self.settings().server;
        let s = server.clone();
        let Ok(Some(token)) = tokio::task::spawn_blocking(move || keychain::load(&s)).await else {
            self.show_window();
            return;
        };
        if let Err(e) = self.activate(token).await {
            tracing::warn!("restoring the session failed: {e:#}");
            if e.downcast_ref::<ApiError>()
                .is_some_and(|a| a.status == 401)
            {
                let _ = tokio::task::spawn_blocking(move || keychain::delete(&server)).await;
            }
            self.show_window();
        }
    }

    /// Looks for a newer release now and every few hours after.
    async fn watch_updates(self: Arc<Self>) {
        loop {
            let installing = self
                .status
                .lock()
                .unwrap()
                .update
                .as_ref()
                .is_some_and(|u| u.installing);
            if !installing {
                match update::check(&self.app).await {
                    Ok(Some(found)) => {
                        tracing::info!("version {} is available", found.version);
                        let view = found.view();
                        *self.update.lock().unwrap() = Some(found);
                        self.update_status(|s| s.update = Some(view));
                    }
                    Ok(None) => {}
                    Err(e) => tracing::warn!("checking for updates failed: {e:#}"),
                }
            }
            tokio::time::sleep(update::INTERVAL).await;
        }
    }

    /// Installs the newer release (Windows), which restarts the app. Not
    /// while live: the installer ends the app.
    async fn install_update(&self) -> anyhow::Result<()> {
        if self.status.lock().unwrap().phase != "idle" {
            anyhow::bail!("End your stream first.");
        }
        let found = self
            .update
            .lock()
            .unwrap()
            .clone()
            .ok_or_else(|| anyhow::anyhow!("There is no update."))?;
        self.update_status(|s| {
            if let Some(u) = &mut s.update {
                u.installing = true;
            }
        });
        let result = update::install(found).await;
        self.update_status(|s| {
            if let Some(u) = &mut s.update {
                u.installing = false;
            }
        });
        result
    }

    fn forget_session(&self) {
        self.release_held(None);
        *self.realtime.lock().unwrap() = None;
        *self.session.lock().unwrap() = None;
        let server = self.settings().server;
        std::thread::spawn(move || keychain::delete(&server));
        self.update_status(|s| {
            *s = Status {
                hotkey_error: s.hotkey_error.clone(),
                update: s.update.clone(),
                ..idle_status()
            }
        });
    }

    /// The settings to stream with: AV1 falls back to H.264 when the check
    /// found no AV1 encoder, with a warning that says so.
    fn stream_settings(&self) -> (Settings, Option<String>) {
        let mut s = self.settings();
        let no_av1 = s.codec() == Codec::Av1
            && self
                .encoder_check
                .lock()
                .unwrap()
                .result
                .as_ref()
                .is_some_and(|c| !c.supports(Codec::Av1));
        if !no_av1 {
            return (s, None);
        }
        s.codec = "h264".into();
        s.encoder = None;
        (s, Some(NO_AV1.into()))
    }

    fn choose_encoder(self: &Arc<Self>, settings: &Settings) -> anyhow::Result<&'static Candidate> {
        let key = format!("{:?}/{:?}", settings.codec(), settings.encoder);
        if let Some((k, c)) = self.encoder.lock().unwrap().as_ref()
            && *k == key
        {
            return Ok(c);
        }
        let chosen = encoder::choose(settings.codec(), settings.encoder.as_deref());
        // The probe here contradicting the saved check means something
        // changed that the fingerprint did not show.
        let contradicted = self
            .encoder_check
            .lock()
            .unwrap()
            .result
            .as_ref()
            .is_some_and(|check| match (&chosen, settings.encoder.as_deref()) {
                (Ok((c, _)), _) => check.works(c.factory) == Some(false),
                (Err(_), Some(name)) => check.works(name) == Some(true),
                (Err(_), None) => check.supports(settings.codec()),
            });
        if contradicted {
            tracing::info!("the encoders changed since they were checked; checking again");
            self.check_encoders(true);
        }
        let (c, skipped) = chosen?;
        for s in skipped {
            tracing::info!("skipped encoder {s}");
        }
        *self.encoder.lock().unwrap() = Some((key, c));
        Ok(c)
    }

    /// The encoders as the window shows them.
    fn encoder_list(&self) -> EncoderList {
        let check = self.encoder_check.lock().unwrap();
        EncoderList {
            encoders: check
                .result
                .iter()
                .flat_map(|c| &c.results)
                .filter_map(|o| {
                    let c = Candidate::by_factory(&o.factory)?;
                    Some(EncoderView {
                        factory: c.factory,
                        label: c.label,
                        codec: match c.codec {
                            Codec::H264 => "h264",
                            Codec::Av1 => "av1",
                        },
                        hardware: c.hardware,
                        error: o.error.clone(),
                    })
                })
                .collect(),
            checked: check.result.is_some(),
            checking: check.probing,
        }
    }

    /// Brings the check of the encoders up to date in the background: the
    /// saved one while it holds (see `encoders`), otherwise a new one;
    /// `force` checks again regardless. The window hears of each change
    /// ("encoders" event).
    fn check_encoders(self: &Arc<Self>, force: bool) {
        {
            let mut check = self.encoder_check.lock().unwrap();
            if check.busy {
                return;
            }
            check.busy = true;
        }
        let this = self.clone();
        std::thread::spawn(move || {
            let fingerprint = encoders::fingerprint();
            let saved = if force {
                None
            } else {
                this.encoder_check
                    .lock()
                    .unwrap()
                    .result
                    .clone()
                    .or_else(|| Checked::load(&this.encoders_path))
                    .filter(|c| c.valid_now(&fingerprint))
            };
            let result = match saved {
                Some(c) => c,
                None => {
                    this.encoder_check.lock().unwrap().probing = true;
                    let _ = this.app.emit("encoders", this.encoder_list());
                    let c = Checked::run(fingerprint);
                    if let Err(e) = c.save(&this.encoders_path) {
                        tracing::warn!("saving the encoder check failed: {e:#}");
                    }
                    c
                }
            };
            *this.encoder_check.lock().unwrap() = EncoderCheck {
                result: Some(result),
                busy: false,
                probing: false,
            };
            let _ = this.app.emit("encoders", this.encoder_list());
        });
    }

    /// What going live shares: the picker's choice (Windows), or a new
    /// choice in the system's dialog. The dialog asks every time; its
    /// choice is restored only to reconnect.
    fn video_source(&self, settings: &Settings) -> VideoSource {
        let default = capture::default_source();
        #[cfg(target_os = "linux")]
        if let VideoSource::Portal { .. } = default {
            return VideoSource::Portal {
                restore_token: None,
                remember: false,
            };
        }
        #[cfg(windows)]
        if let Some(src) = settings.source.as_deref().and_then(capture::windows::parse) {
            return src;
        }
        let _ = settings;
        default
    }

    async fn go_live(self: &Arc<Self>, opts: StartOptions) -> anyhow::Result<()> {
        let mut generation = self.op.lock().await;
        if self.live.lock().unwrap().is_some() {
            return Ok(());
        }
        let client = self.client()?;
        let (settings, fallback) = self.stream_settings();
        self.update_status(|s| {
            s.phase = "starting";
            s.error = None;
            s.warnings.clear();
        });
        let result = self.start(&client, &settings, opts).await;
        match result {
            Ok((publisher, dest, mut warnings, source)) => {
                *generation += 1;
                warnings.splice(0..0, fallback);
                let room_url = dest
                    .room_slug
                    .as_deref()
                    .map(|r| client.room_url(r).to_string());
                if let Some(url) = &room_url {
                    let _ = self.app.clipboard().write_text(url.clone());
                }
                if let Some(rt) = self.realtime.lock().unwrap().as_ref() {
                    rt.follow(dest.room_slug.clone());
                }
                let encoder = format!(
                    "{} ({})",
                    publisher.encoder_info.label, publisher.encoder_info.factory
                );
                *self.live.lock().unwrap() = Some(Live {
                    publisher,
                    dest,
                    client,
                    source,
                    chosen: settings.bitrate_kbps,
                    bitrate: settings.bitrate(),
                    target: 0,
                    applied: settings.bitrate(),
                    generation: *generation,
                });
                self.update_status(|s| {
                    s.phase = "live";
                    s.room_url = room_url;
                    s.encoder = Some(encoder);
                    s.bitrate_kbps = Some(settings.bitrate());
                    s.limited = false;
                    s.warnings = warnings;
                });
                tokio::spawn(watch(self.clone(), *generation));
                Ok(())
            }
            Err(e) => {
                self.update_status(|s| s.phase = "idle");
                // Closing the system's dialog is no error.
                if e.is::<capture::Cancelled>() {
                    return Ok(());
                }
                Err(e)
            }
        }
    }

    async fn start(
        self: &Arc<Self>,
        client: &Client,
        settings: &Settings,
        opts: StartOptions,
    ) -> anyhow::Result<(publish::Publisher, Destination, Vec<String>, VideoSource)> {
        let (prepared, warnings, source) = match self.take_held(&opts, settings) {
            Some(h) => (h.prepared, h.warnings, h.source),
            None => {
                let source = self.video_source(settings);
                let (prepared, warnings) = self.prepare(settings, &source).await?;
                let source = reopen(source, &prepared.capture);
                (prepared, warnings, source)
            }
        };
        // The stream is created last, so a cancelled screen choice does not
        // leave one behind. When the server asks the user first, what was
        // opened is held for the answer, so it does not ask again.
        let dest = match client.start_stream(&opts).await {
            Ok(dest) => dest,
            Err(e) => {
                if asks_user(&e) {
                    self.hold(Held {
                        since: Instant::now(),
                        room: opts.room.clone(),
                        settings: settings.clone(),
                        prepared,
                        warnings,
                        source,
                    });
                }
                return Err(e);
            }
        };
        match publish(prepared, settings, &dest) {
            Ok(p) => Ok((p, dest, warnings, source)),
            Err(e) => {
                if let Some(id) = &dest.stream_id {
                    let _ = client.end_stream(id).await;
                }
                Err(e)
            }
        }
    }

    /// Holds what a go-live opened until the user answers the server's
    /// question, for `HOLD` at most.
    fn hold(self: &Arc<Self>, held: Held) {
        let since = held.since;
        let old = self.held.lock().unwrap().replace(held);
        drop(old);
        let this = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(HOLD).await;
            this.release_held(Some(since));
        });
    }

    /// The held capture, when this go-live answers its question; any other
    /// go-live closes it.
    fn take_held(&self, opts: &StartOptions, settings: &Settings) -> Option<Held> {
        let held = self.held.lock().unwrap().take()?;
        let answers = (opts.link_fallback || opts.replace)
            && opts.room == held.room
            && *settings == held.settings
            && held.since.elapsed() < HOLD;
        if !answers {
            tracing::info!("closing the capture held for another go-live");
            return None;
        }
        Some(held)
    }

    /// Closes the held capture: the one held since `since`, or any.
    fn release_held(&self, since: Option<Instant>) {
        let held = {
            let mut held = self.held.lock().unwrap();
            if since.is_some_and(|s| held.as_ref().is_none_or(|h| h.since != s)) {
                return;
            }
            held.take()
        };
        if held.is_some() {
            tracing::info!("closed the capture held for the user's answer");
        }
    }

    /// Picks the encoder and opens the capture (the portal may ask what to
    /// share) and the audio.
    async fn prepare(
        self: &Arc<Self>,
        settings: &Settings,
        source: &VideoSource,
    ) -> anyhow::Result<(Prepared, Vec<String>)> {
        let s = settings.clone();
        let this = self.clone();
        let encoder = tokio::task::spawn_blocking(move || this.choose_encoder(&s)).await??;
        let capture =
            capture::open(source, settings.preset.fps(), encoder.copies_from_capture()).await?;
        let mode = settings.audio_mode();
        let audio = tokio::task::spawn_blocking(move || audio::open(&mode)).await??;
        let warnings = audio
            .as_ref()
            .map(|a| a.warnings.clone())
            .unwrap_or_default();
        Ok((
            Prepared {
                encoder,
                capture,
                audio,
            },
            warnings,
        ))
    }

    /// After the connection dropped: publishes again to the same stream
    /// (its WHIP URL and token stay valid while the server waits for the
    /// publisher to come back), a few times with backoff, while the user
    /// does not stop. An attempt counts once the server receives the
    /// stream.
    async fn reconnect(self: &Arc<Self>, generation: u64, error: String) -> bool {
        tracing::warn!("the stream failed ({error}); reconnecting");
        let dest = {
            let live = self.live.lock().unwrap();
            let Some(live) = live.as_ref().filter(|l| l.generation == generation) else {
                return false;
            };
            // A WHIP DELETE would end the stream.
            live.publisher.stop_without_ending();
            live.dest.clone()
        };
        self.update_status(|s| {
            s.phase = "reconnecting";
            s.error = Some(format!("Connection lost ({error}). Reconnecting…"));
        });
        for delay in [1, 2, 4, 8, 8] {
            tokio::time::sleep(Duration::from_secs(delay)).await;
            let settings = self.stream_settings().0;
            // What is shared now: it may have changed since the last try.
            let source = self.live.lock().unwrap().as_ref().map(|l| l.source.clone());
            let Some(source) = source else { return false };
            let attempt = async {
                let p = publish(self.prepare(&settings, &source).await?.0, &settings, &dest)?;
                connected(p).await
            }
            .await;
            let mut guard = self.live.lock().unwrap();
            let Some(live) = guard.as_mut().filter(|l| l.generation == generation) else {
                // Stopped meanwhile.
                if let Ok(p) = attempt {
                    p.stop();
                }
                return false;
            };
            match attempt {
                Ok(p) => {
                    // Until its first frame fixes the size, the new
                    // encoder gets the bitrate in use before (the last
                    // automatic one, a better guess than the preset's).
                    live.publisher = p;
                    live.applied = 0;
                    live.apply_bitrate();
                    drop(guard);
                    self.update_status(|s| {
                        s.phase = "live";
                        s.error = None;
                    });
                    return true;
                }
                Err(e) => tracing::warn!("reconnecting failed: {e:#}"),
            }
        }
        false
    }

    async fn stop(&self, error: Option<String>) {
        let _guard = self.op.lock().await;
        let Some(live) = self.live.lock().unwrap().take() else {
            return;
        };
        live.publisher.stop();
        if let Some(rt) = self.realtime.lock().unwrap().as_ref() {
            rt.follow(None);
        }
        // Stopping sends the WHIP DELETE, which ends the stream; this
        // covers a pipeline that failed without sending it.
        if let Some(id) = &live.dest.stream_id
            && let Err(e) = live.client.end_stream(id).await
            && e.downcast_ref::<ApiError>().is_none_or(|a| a.status != 404)
        {
            tracing::warn!("ending the stream failed: {e:#}");
        }
        self.update_status(|s| {
            s.phase = "idle";
            s.room_url = None;
            s.bitrate_kbps = None;
            s.limited = false;
            s.audio.clear();
            s.low = None;
            s.error = error;
        });
    }

    /// Shares something else while live, without ending the stream: the
    /// picker's choice (`id`, Windows), or a new choice in the system's
    /// dialog.
    async fn change_source(self: &Arc<Self>, id: Option<String>) -> anyhow::Result<()> {
        let (generation, copy) = {
            let live = self.live.lock().unwrap();
            let live = live.as_ref().ok_or_else(|| anyhow::anyhow!("not live"))?;
            (
                live.generation,
                live.publisher.encoder_info.copies_from_capture(),
            )
        };
        let settings = self.settings();
        let source = match &id {
            #[cfg(windows)]
            Some(id) => {
                capture::windows::parse(id).ok_or_else(|| anyhow::anyhow!("unknown source {id}"))?
            }
            _ => self.video_source(&settings),
        };
        let capture = match capture::open(&source, settings.preset.fps(), copy).await {
            Ok(c) => c,
            // The dialog was closed: keep sharing what is shared.
            Err(e) if e.is::<capture::Cancelled>() => return Ok(()),
            Err(e) => return Err(e),
        };
        let source = reopen(source, &capture);
        {
            let mut live = self.live.lock().unwrap();
            // Stopped meanwhile: the capture closes here.
            let Some(live) = live.as_mut().filter(|l| l.generation == generation) else {
                return Ok(());
            };
            live.publisher.switch_capture(capture)?;
            live.source = source;
        }
        // The picker's choice is also what the next stream starts with.
        if let Some(id) = id {
            let mut settings = self.settings.lock().unwrap();
            settings.source = Some(id);
            settings.save(&self.settings_path)?;
        }
        Ok(())
    }

    /// Applies the quality and bitrate settings to the live stream.
    fn apply_quality(&self) {
        let settings = self.stream_settings().0;
        let applied = {
            let mut live = self.live.lock().unwrap();
            let Some(live) = live.as_mut() else { return };
            live.publisher
                .set_video(settings.preset.height(), settings.preset.fps());
            live.chosen = settings.bitrate_kbps;
            live.bitrate = settings.bitrate();
            live.apply_bitrate()
        };
        tracing::info!(
            "quality {:?}, video bitrate {} kbit/s",
            settings.preset,
            applied.0
        );
        self.update_status(|s| {
            s.bitrate_kbps = Some(applied.0);
            s.limited = applied.1;
        });
    }

    /// Applies the server's target: the stream's bitrate, minus audio, as
    /// a ceiling on the user's own choice.
    fn apply_target(&self, stream_id: &str, max_bitrate: u64) {
        let applied = {
            let mut live = self.live.lock().unwrap();
            let Some(live) = live
                .as_mut()
                .filter(|l| l.dest.stream_id.as_deref() == Some(stream_id))
            else {
                return;
            };
            live.target = max_bitrate;
            live.apply_bitrate()
        };
        let changed = self.status.lock().unwrap().bitrate_kbps != Some(applied.0);
        if changed {
            tracing::info!(
                "video bitrate {} kbit/s (server target {max_bitrate} bit/s)",
                applied.0
            );
            self.update_status(|s| {
                s.bitrate_kbps = Some(applied.0);
                s.limited = applied.1;
            });
        }
    }

    fn register_hotkey(self: &Arc<Self>) {
        let gs = self.app.global_shortcut();
        let _ = gs.unregister_all();
        let hotkey = self.settings().hotkey;
        let error = if hotkey.trim().is_empty() {
            None
        } else {
            let core = self.clone();
            gs.on_shortcut(hotkey.as_str(), move |_, _, event| {
                if event.state != ShortcutState::Pressed {
                    return;
                }
                let core = core.clone();
                tauri::async_runtime::spawn(async move {
                    if core.live.lock().unwrap().is_some() {
                        core.stop(None).await;
                    } else {
                        core.request_go_live(None);
                    }
                });
            })
            .err()
            .map(|e| {
                #[cfg(target_os = "linux")]
                if capture::is_wayland() {
                    return "Global hotkeys are not available on Wayland yet.".to_owned();
                }
                format!("The hotkey {hotkey} could not be registered: {e}")
            })
        };
        self.update_status(|s| s.hotkey_error = error);
    }

    fn handle_link(&self, url: &url::Url) {
        if url.scheme() != "cupstream" {
            return;
        }
        // cupstream://go-live?room=<slug> goes live; anything else opens
        // the window.
        if url.host_str() == Some("go-live") {
            let room = url
                .query_pairs()
                .find(|(k, _)| k == "room")
                .map(|(_, v)| v.into_owned());
            self.request_go_live(room.filter(|r| !r.is_empty()));
        } else {
            self.show_window();
        }
    }
}

/// Waits until the server receives a new publisher's stream. Failing,
/// the publisher stops without ending the stream, to try again.
async fn connected(p: publish::Publisher) -> anyhow::Result<publish::Publisher> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let failed = match p.poll_connected() {
            Some(Ok(())) => return Ok(p),
            Some(Err(e)) => e,
            None if tokio::time::Instant::now() >= deadline => "the server received nothing".into(),
            None => {
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        p.stop_without_ending();
        anyhow::bail!(failed);
    }
}

/// Follows a live pipeline: stops on errors and shows which applications
/// are heard.
async fn watch(core: Arc<Core>, generation: u64) {
    let mut tick = tokio::time::interval(Duration::from_millis(250));
    loop {
        tick.tick().await;
        let (error, audio, low, bitrate) = {
            let mut live = core.live.lock().unwrap();
            let Some(live) = live.as_mut().filter(|l| l.generation == generation) else {
                return;
            };
            let bus = live.publisher.bus();
            let mut error = None;
            while let Some(msg) = bus.pop() {
                // Errors of the low-quality version are handled inside.
                // The first error is the cause; later ones (an encoder that
                // got no usable caps) follow from it.
                if let Some(e) = live.publisher.check(&msg)
                    && error.is_none()
                {
                    error = Some(e);
                }
            }
            let low = LowView::of(&live.publisher, live.dest.low_quality);
            let audio: Vec<AudioStream> = live
                .publisher
                .audio()
                .map(|a| {
                    a.streams()
                        .into_iter()
                        .map(|s| AudioStream {
                            name: s.name,
                            captured: s.captured,
                        })
                        .collect()
                })
                .unwrap_or_default();
            (error, audio, low, live.apply_bitrate())
        };
        if let Some(e) = error {
            if !core.reconnect(generation, e.clone()).await {
                core.stop(Some(format!("The stream stopped: {e}"))).await;
                return;
            }
            continue;
        }
        let changed = {
            let st = core.status.lock().unwrap();
            st.audio != audio
                || st.low.as_ref() != Some(&low)
                || (st.bitrate_kbps, st.limited) != (Some(bitrate.0), bitrate.1)
        };
        if changed {
            core.update_status(|s| {
                s.audio = audio;
                s.low = Some(low);
                s.bitrate_kbps = Some(bitrate.0);
                s.limited = bitrate.1;
            });
        }
    }
}

// --- Commands for the window ------------------------------------------

#[tauri::command]
fn status(core: State<'_, Arc<Core>>) -> Status {
    core.status.lock().unwrap().clone()
}

#[tauri::command]
async fn sign_in(core: State<'_, Arc<Core>>) -> CmdResult<()> {
    let server = core.settings().server;
    core.update_status(|s| s.phase = "signingIn");
    let result: anyhow::Result<()> = async {
        let flow = SignIn::start(&server, &device_name()).await?;
        core.app
            .opener()
            .open_url(flow.url.as_str(), None::<&str>)?;
        let signed_in = flow.finish().await?;
        let token = signed_in.token.clone();
        let s = server.clone();
        tokio::task::spawn_blocking(move || keychain::store(&s, &token)).await??;
        core.activate(signed_in.token).await
    }
    .await;
    core.update_status(|s| s.phase = "idle");
    core.show_window();
    Ok(result?)
}

#[tauri::command]
async fn sign_out(core: State<'_, Arc<Core>>) -> CmdResult<()> {
    core.stop(None).await;
    if let Err(e) = core.client()?.sign_out().await {
        tracing::warn!("signing out on the server failed: {e:#}");
    }
    core.forget_session();
    Ok(())
}

#[tauri::command]
async fn go_live(
    core: State<'_, Arc<Core>>,
    room: Option<String>,
    link_fallback: bool,
    replace: bool,
    source: Option<String>,
) -> CmdResult<()> {
    let core = core.inner().clone();
    // The picker's choice; it is also what the next stream starts with.
    if let Some(source) = source {
        let mut settings = core.settings.lock().unwrap();
        settings.source = Some(source);
        settings.save(&core.settings_path).map_err(CmdError::from)?;
    }
    let room = match room {
        Some(room) => Some(room),
        None => core.chosen_room().await,
    };
    Ok(core
        .go_live(StartOptions {
            room,
            link_fallback,
            replace,
        })
        .await?)
}

/// The user cancelled the question going live asked: closes what it opened.
#[tauri::command]
fn cancel_go_live(core: State<'_, Arc<Core>>) {
    core.release_held(None);
}

/// A screen or window in the picker, with a PNG thumbnail as a data URL.
#[derive(Serialize)]
#[cfg_attr(not(windows), allow(dead_code))]
#[serde(rename_all = "camelCase")]
struct SourceView {
    id: String,
    kind: &'static str,
    title: String,
    width: i32,
    height: i32,
    thumbnail: Option<String>,
}

/// What can be shared, for the picker (Windows; empty elsewhere).
#[tauri::command]
async fn list_sources() -> CmdResult<Vec<SourceView>> {
    #[cfg(windows)]
    {
        use base64::Engine;
        let list = tokio::task::spawn_blocking(|| {
            let sources = capture::windows::list();
            // A frame each, four at a time.
            let thumbs: Vec<Option<String>> = std::thread::scope(|s| {
                sources
                    .chunks(4)
                    .flat_map(|chunk| {
                        let handles: Vec<_> = chunk
                            .iter()
                            .map(|src| s.spawn(|| capture::windows::thumbnail(&src.id, 320).ok()))
                            .collect();
                        handles
                            .into_iter()
                            .map(|h| h.join().ok().flatten())
                            .collect::<Vec<_>>()
                    })
                    .map(|png| {
                        png.map(|p| {
                            format!(
                                "data:image/png;base64,{}",
                                base64::engine::general_purpose::STANDARD.encode(p)
                            )
                        })
                    })
                    .collect()
            });
            sources
                .into_iter()
                .zip(thumbs)
                .map(|(src, thumbnail)| SourceView {
                    id: src.id,
                    kind: src.kind,
                    title: src.title,
                    width: src.width,
                    height: src.height,
                    thumbnail,
                })
                .collect()
        })
        .await
        .map_err(|e| CmdError::from(anyhow::Error::from(e)))?;
        Ok(list)
    }
    #[cfg(not(windows))]
    Ok(Vec::new())
}

/// Shares something else while live: `source` is the picker's choice
/// (Windows); without it the system's dialog asks.
#[tauri::command]
async fn change_source(core: State<'_, Arc<Core>>, source: Option<String>) -> CmdResult<()> {
    Ok(core.inner().change_source(source).await?)
}

#[tauri::command]
async fn stop(core: State<'_, Arc<Core>>) -> CmdResult<()> {
    core.stop(None).await;
    Ok(())
}

#[tauri::command]
fn get_settings(core: State<'_, Arc<Core>>) -> Settings {
    core.settings()
}

#[tauri::command]
fn save_settings(core: State<'_, Arc<Core>>, settings: Settings) -> CmdResult<()> {
    let old = core.settings();
    let server_changed = old.server != settings.server;
    let quality_changed =
        old.preset != settings.preset || old.bitrate_kbps != settings.bitrate_kbps;
    settings.save(&core.settings_path).map_err(CmdError::from)?;
    *core.settings.lock().unwrap() = settings;
    core.register_hotkey();
    // Quality applies at once; the encoder and audio the next time.
    if quality_changed {
        core.apply_quality();
    }
    if server_changed {
        *core.realtime.lock().unwrap() = None;
        *core.session.lock().unwrap() = None;
        core.update_status(|s| s.user = None);
        let core = core.inner().clone();
        tauri::async_runtime::spawn(async move { core.restore_session().await });
    }
    Ok(())
}

/// The encoders that are installed and whether each works here.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct EncoderList {
    encoders: Vec<EncoderView>,
    /// Whether there is a check, saved or new.
    checked: bool,
    /// Whether encoders are being probed now.
    checking: bool,
}

/// One encoder and whether it works on this computer.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct EncoderView {
    factory: &'static str,
    label: &'static str,
    codec: &'static str,
    hardware: bool,
    error: Option<String>,
}

#[tauri::command]
fn encoders(core: State<'_, Arc<Core>>) -> EncoderList {
    core.encoder_list()
}

/// Probes the encoders again, at the user's request.
#[tauri::command]
fn check_encoders(core: State<'_, Arc<Core>>) {
    core.check_encoders(true);
}

#[tauri::command]
async fn account(core: State<'_, Arc<Core>>) -> CmdResult<Account> {
    Ok(core.client()?.account().await?)
}

#[tauri::command]
async fn stream_rooms(core: State<'_, Arc<Core>>) -> CmdResult<StreamRooms> {
    Ok(core.client()?.stream_rooms().await?)
}

/// Remembers the room the window's Go live streams in.
#[tauri::command]
fn set_room(core: State<'_, Arc<Core>>, room: RoomChoice) -> CmdResult<()> {
    let mut settings = core.settings.lock().unwrap();
    settings.room = room;
    Ok(settings.save(&core.settings_path)?)
}

#[tauri::command]
async fn set_start_mode(core: State<'_, Arc<Core>>, mode: String) -> CmdResult<()> {
    let client = core.client()?;
    let account = client.account().await?;
    Ok(client.set_start_mode(&account, &mode).await?)
}

#[tauri::command]
async fn set_visibility(core: State<'_, Arc<Core>>, visibility: String) -> CmdResult<()> {
    let client = core.client()?;
    let account = client.account().await?;
    Ok(client
        .set_visibility(&account.room_slug, &visibility)
        .await?)
}

#[tauri::command]
fn copy_link(core: State<'_, Arc<Core>>) -> CmdResult<()> {
    if let Some(url) = core.status.lock().unwrap().room_url.clone() {
        core.app
            .clipboard()
            .write_text(url)
            .map_err(|e| CmdError::from(anyhow::Error::from(e)))?;
    }
    Ok(())
}

#[tauri::command]
fn open_room(core: State<'_, Arc<Core>>) -> CmdResult<()> {
    if let Some(url) = core.status.lock().unwrap().room_url.clone() {
        core.app
            .opener()
            .open_url(url, None::<&str>)
            .map_err(|e| CmdError::from(anyhow::Error::from(e)))?;
    }
    Ok(())
}

#[tauri::command]
async fn install_update(core: State<'_, Arc<Core>>) -> CmdResult<()> {
    core.install_update().await.map_err(Into::into)
}

#[tauri::command]
async fn quit(core: State<'_, Arc<Core>>) -> CmdResult<()> {
    core.stop(None).await;
    core.app.exit(0);
    Ok(())
}

// --- Setup -------------------------------------------------------------

fn build_tray(app: &tauri::App, core: &Arc<Core>) -> tauri::Result<()> {
    let toggle = MenuItem::with_id(app, "toggle", "Go live", false, None::<&str>)?;
    let copy = MenuItem::with_id(app, "copy", "Copy room link", true, None::<&str>)?;
    let open = MenuItem::with_id(app, "open", "Open CupStream", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&toggle, &copy, &open, &quit])?;
    *core.toggle_item.lock().unwrap() = Some(toggle);

    let c = core.clone();
    let mut tray = TrayIconBuilder::with_id("main")
        .tooltip("CupStream")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(move |_, event| {
            let core = c.clone();
            match event.id.as_ref() {
                "toggle" => {
                    tauri::async_runtime::spawn(async move {
                        if core.live.lock().unwrap().is_some() {
                            core.stop(None).await;
                        } else {
                            core.request_go_live(None);
                        }
                    });
                }
                "copy" => {
                    if let Some(url) = core.status.lock().unwrap().room_url.clone() {
                        let _ = core.app.clipboard().write_text(url);
                    }
                }
                "open" => core.show_window(),
                "quit" => {
                    tauri::async_runtime::spawn(async move {
                        core.stop(None).await;
                        core.app.exit(0);
                    });
                }
                _ => {}
            }
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
                && let Some(core) = tray.app_handle().try_state::<Arc<Core>>()
            {
                core.show_window();
            }
        });
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    tray.build(app)?;
    Ok(())
}

pub fn run() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();

    let builder = tauri::Builder::default()
        // A second launch (or a cupstream:// link) goes to the running app.
        .plugin(tauri_plugin_single_instance::init(|app, _, _| {
            if let Some(core) = app.try_state::<Arc<Core>>() {
                core.show_window();
            }
        }))
        .plugin(tauri_plugin_deep_link::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_global_shortcut::Builder::new().build());
    #[cfg(windows)]
    let builder = builder.plugin(tauri_plugin_updater::Builder::new().build());
    builder
        .setup(|app| {
            cupstream_media::init()?;
            let config_dir = app.path().app_config_dir()?;
            let settings_path = config_dir.join("settings.json");
            let (events, mut events_rx) = mpsc::unbounded_channel();
            let core = Arc::new(Core {
                app: app.handle().clone(),
                settings: Mutex::new(Settings::load(&settings_path)),
                settings_path,
                session: Mutex::default(),
                live: Mutex::default(),
                held: Mutex::default(),
                status: Mutex::new(idle_status()),
                realtime: Mutex::default(),
                events,
                op: tokio::sync::Mutex::new(0),
                encoder: Mutex::default(),
                encoders_path: config_dir.join("encoders.json"),
                encoder_check: Mutex::default(),
                toggle_item: Mutex::default(),
                update: Mutex::default(),
            });
            app.manage(core.clone());
            core.check_encoders(false);
            build_tray(app, &core)?;
            core.register_hotkey();

            // Development builds register the scheme themselves; installed
            // ones get it from the package.
            #[cfg(all(debug_assertions, any(target_os = "linux", windows)))]
            if let Err(e) = app.deep_link().register_all() {
                tracing::warn!("registering cupstream:// failed: {e}");
            }
            let c = core.clone();
            app.deep_link().on_open_url(move |event| {
                for url in event.urls() {
                    c.handle_link(&url);
                }
            });

            let c = core.clone();
            tauri::async_runtime::spawn(async move {
                c.restore_session().await;
                if let Ok(Some(urls)) = c.app.deep_link().get_current() {
                    for url in urls {
                        c.handle_link(&url);
                    }
                }
            });

            tauri::async_runtime::spawn(core.clone().watch_updates());

            let c = core.clone();
            tauri::async_runtime::spawn(async move {
                while let Some(event) = events_rx.recv().await {
                    match event {
                        realtime::Event::GoLive { room } => c.request_go_live(room),
                        realtime::Event::BitrateTarget {
                            stream_id,
                            max_bitrate,
                        } => c.apply_target(&stream_id, max_bitrate),
                        realtime::Event::SignedOut => {
                            c.stop(None).await;
                            c.forget_session();
                            c.show_window();
                        }
                    }
                }
            });
            Ok(())
        })
        // Closing the window keeps the app in the tray.
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .invoke_handler(tauri::generate_handler![
            status,
            sign_in,
            sign_out,
            go_live,
            cancel_go_live,
            list_sources,
            change_source,
            stop,
            get_settings,
            save_settings,
            encoders,
            check_encoders,
            account,
            stream_rooms,
            set_room,
            set_start_mode,
            set_visibility,
            copy_link,
            open_room,
            install_update,
            quit,
        ])
        .run(tauri::generate_context!())
        .expect("error while running CupStream");
}
