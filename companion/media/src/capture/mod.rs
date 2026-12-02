//! Screen capture sources. On Wayland the system's screen-sharing dialog
//! (xdg-desktop-portal) picks the screen or window and PipeWire delivers
//! it; a restore token avoids asking again. X11 uses ximagesrc. Windows
//! uses d3d11screencapturesrc: DXGI Desktop Duplication for screens and
//! Windows.Graphics.Capture for windows (see `screen_capture`).

use anyhow::Context;
use gst::prelude::*;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

/// What to capture.
#[derive(Clone, Debug)]
pub enum VideoSource {
    /// A moving test pattern (CI and pipeline tests).
    Test,
    /// The screen-sharing portal (Wayland, and X11 desktops that have it).
    #[cfg(target_os = "linux")]
    Portal {
        /// From an earlier capture, to skip the dialog.
        restore_token: Option<String>,
        /// Whether the choice's restore token stays valid after this
        /// process exits; otherwise only while it runs (the app asks at
        /// every go-live and restores the choice only to reconnect).
        remember: bool,
    },
    /// The whole X11 screen, or one window by its XID.
    #[cfg(target_os = "linux")]
    X11 { window: Option<u64> },
    /// A PipeWire video node by name or serial, without the portal: for
    /// testing the capture path with any PipeWire video source.
    #[cfg(target_os = "linux")]
    PipeWire { target: String },
    /// A monitor by index.
    #[cfg(windows)]
    Monitor(u32),
    /// A monitor by its HMONITOR (what the app's picker lists).
    #[cfg(windows)]
    MonitorHandle(u64),
    /// A window by its HWND.
    #[cfg(windows)]
    Window(u64),
}

/// An open capture: a source bin with one raw video pad, and whatever must
/// stay alive while it runs (the portal session).
pub struct Capture {
    pub bin: gst::Bin,
    /// A token to capture the same source again without the dialog.
    pub restore_token: Option<String>,
    /// The frame rate the bin's output is limited to.
    fps: Arc<AtomicU32>,
    /// The capsfilter "rate" of sources that make frames at the frame rate
    /// they negotiate (see `rate_filter`).
    rate: Option<gst::Element>,
    _keep: Box<dyn std::any::Any + Send>,
}

impl Capture {
    fn plain(bin: gst::Bin) -> Self {
        Self {
            rate: bin.by_name("rate"),
            bin,
            restore_token: None,
            fps: Arc::default(),
            _keep: Box::new(()),
        }
    }

    /// Changes the frame rate the capture is limited to, while it runs. A
    /// source with a capsfilter "rate" negotiates the new frame rate, and
    /// the encoder after it follows.
    pub fn set_fps(&self, fps: u32) {
        self.fps.store(fps, Ordering::Relaxed);
        if let Some(rate) = &self.rate {
            let caps = rate.property::<gst::Caps>("caps");
            let new = with_frame_rate(&caps, fps);
            if new != caps {
                rate.set_property("caps", new);
            }
        }
    }
}

/// The user closed the system's dialog without choosing anything to share.
#[derive(Debug)]
pub struct Cancelled;

impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("nothing was chosen to share")
    }
}

impl std::error::Error for Cancelled {}

/// The X11 or Wayland session, from the environment.
#[cfg(target_os = "linux")]
pub fn is_wayland() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_some()
        || std::env::var("XDG_SESSION_TYPE").is_ok_and(|t| t == "wayland")
}

/// The default source for this system.
pub fn default_source() -> VideoSource {
    #[cfg(target_os = "linux")]
    return if is_wayland() {
        VideoSource::Portal {
            restore_token: None,
            remember: true,
        }
    } else {
        VideoSource::X11 { window: None }
    };
    #[cfg(windows)]
    return VideoSource::Monitor(0);
    #[allow(unreachable_code)]
    VideoSource::Test
}

fn bin_from(desc: &str) -> anyhow::Result<gst::Bin> {
    gst::parse::bin_from_description(desc, true).with_context(|| format!("creating {desc}"))
}

/// What every screen source ends with: square pixels. pipewiresrc leaves
/// the pixel aspect ratio out of its caps, and negotiation then fills it in
/// from the converters' accepted range, fixating to its lower bound,
/// 1/2147483647: videoconvertscale then fixates a 1-pixel width and
/// vapostproc fails to compute the display aspect ratio ("integer
/// overflow"), on every start. Screens have square pixels, so say so;
/// (ANY) keeps DMA-BUF and D3D11 memory.
pub(crate) fn capture_tail() -> &'static str {
    "capsfilter caps=\"video/x-raw(ANY),pixel-aspect-ratio=1/1\""
}

/// These caps with the frame rate `fps`, and without the maximum frame
/// rate some sources add. Encoders budget the bits of each frame from the
/// frame rate in their caps, not from the timestamps: told 165 fps
/// (PipeWire announces the monitor's refresh rate) while getting 60, they
/// deliver about 60/165 of their bitrate.
pub(crate) fn with_frame_rate(caps: &gst::CapsRef, fps: u32) -> gst::Caps {
    let mut caps = caps.to_owned();
    let fps = i32::try_from(fps.max(1)).unwrap_or(i32::MAX);
    for s in caps.make_mut().iter_mut() {
        s.set("framerate", gst::Fraction::new(fps, 1));
        s.remove_field("max-framerate");
    }
    caps
}

/// A capsfilter fixing the frame rate of a source that makes frames at
/// the frame rate it negotiates, so it makes them at the stream's and its
/// caps say so: d3d11screencapturesrc otherwise picks 30 fps whatever the
/// stream's. `Capture::set_fps` changes it while live; the source then
/// negotiates again.
#[cfg(windows)]
fn rate_filter(fps: u32) -> String {
    format!("capsfilter name=rate caps=\"video/x-raw(ANY),framerate={fps}/1\"")
}

/// After a WGC capture: sends a frame at the frame rate the capture
/// negotiated, the last one again when none came. d3d11screencapturesrc
/// takes a frame from Windows.Graphics.Capture only when the picture
/// changed, so a still window gives about one a second, or none for as
/// long as nothing changes: the stream cannot start (whipclientsink waits
/// for a keyframe, and the first frames went before it was ready), and a
/// viewer who joins waits for something to change, since a keyframe
/// request is answered with the next frame. A live aggregator outputs at
/// its frame rate whether or not a new frame came, keeping the last one,
/// and d3d11compositor does so on the GPU. It starts with the first frame
/// (`ignore-inactive-pads`) and times its output from it
/// (`start-time-selection=first`): from running time 0, the default, it
/// would first send every frame "missed" before the capture's first one,
/// hundreds at once with stale timestamps, which ended whipclientsink's
/// session before it was offered whenever the first frame came late (a
/// screen in HDR). Its output keeps the capture's size (see
/// `follow_input_size`).
#[cfg(windows)]
const REPEAT_FRAMES: &str = "d3d11compositor name=repeat ignore-inactive-pads=true start-time-selection=first ! capsfilter name=follow";

/// Keeps the size of REPEAT_FRAMES' output that of its input. Left to
/// itself the compositor takes the size the stream asks for downstream
/// (`height=1080`, any width), squashing the picture, and the stream's
/// encoded size is fixed from the first frame's.
#[cfg(windows)]
fn follow_input_size(bin: gst::Bin) -> gst::Bin {
    let (Some(repeat), Some(follow)) = (bin.by_name("repeat"), bin.by_name("follow")) else {
        return bin;
    };
    let follow = follow.downgrade();
    for pad in repeat.sink_pads() {
        let follow = follow.clone();
        pad.add_probe(gst::PadProbeType::EVENT_DOWNSTREAM, move |_, info| {
            if let Some(gst::PadProbeData::Event(ev)) = &info.data
                && let gst::EventView::Caps(c) = ev.view()
                && let Some(s) = c.caps().structure(0)
                && let (Ok(w), Ok(h)) = (s.get::<i32>("width"), s.get::<i32>("height"))
                && let Some(follow) = follow.upgrade()
            {
                let caps = gst::Caps::builder_full_with_any_features()
                    .structure(
                        gst::Structure::builder("video/x-raw")
                            .field("width", w)
                            .field("height", h)
                            .build(),
                    )
                    .build();
                follow.set_property("caps", caps);
            }
            gst::PadProbeReturn::Ok
        });
    }
    bin
}

/// A screen's capture bin (`target`: d3d11screencapturesrc's monitor-index
/// or monitor-handle): DXGI Desktop Duplication when it starts here and
/// the screen is not in advanced colour (`hdr`), otherwise
/// Windows.Graphics.Capture with REPEAT_FRAMES.
///
/// WGC, as d3d11screencapturesrc uses it, does not hand over every frame
/// even of a screen that changes at every refresh: about 55 fps whatever
/// the screen's refresh rate or the stream's frame rate. Duplication gives
/// a frame at the stream's rate, repeating the last one while nothing
/// changes. It does not start everywhere (a screen driven by another GPU,
/// the secure desktop, too many duplications at once), hence the trial
/// start, and on a screen in HDR its colours are wrong (see
/// `windows::advanced_color`), so such screens use WGC, which Windows
/// tone-maps to SDR. Windows can only be captured with WGC.
#[cfg(windows)]
fn screen_bin(target: &str, hdr: bool, fps: u32, tail: &str) -> anyhow::Result<gst::Bin> {
    let trial = format!("d3d11screencapturesrc capture-api=dxgi {target} ! fakesink");
    let starts = || {
        gst::parse::launch(&trial).is_ok_and(|p| {
            let ok = p.set_state(gst::State::Paused).is_ok();
            let _ = p.set_state(gst::State::Null);
            ok
        })
    };
    if hdr {
        tracing::info!("{target} is in HDR; capturing with WGC, which tone-maps it");
    } else if starts() {
        return bin_from(&format!(
            "d3d11screencapturesrc capture-api=dxgi show-cursor=true {target} ! {} ! {tail}",
            rate_filter(fps)
        ));
    } else {
        tracing::warn!("DXGI Desktop Duplication does not start for {target}; capturing with WGC");
    }
    Ok(follow_input_size(bin_from(&format!(
        "d3d11screencapturesrc capture-api=wgc show-cursor=true {target} ! {} ! {} ! {tail}",
        rate_filter(fps),
        REPEAT_FRAMES
    ))?))
}

/// Drops frames that come sooner after the last one kept than `fps`
/// allows, by their timestamps. Screen sources deliver frames when
/// something changes, sometimes faster than the stream's frame rate. This
/// replaces videorate, which aborts the process in GStreamer 1.24 on the
/// variable frame rate (0/1) screen captures report. `fps` can change
/// while frames flow.
pub(crate) fn limit_frame_rate(pad: &gst::Pad, fps: Arc<AtomicU32>) {
    let last = std::sync::Mutex::new(None::<u64>);
    pad.add_probe(gst::PadProbeType::BUFFER, move |_, info| {
        let Some(pts) = info.buffer().and_then(|b| b.pts()).map(|t| t.nseconds()) else {
            return gst::PadProbeReturn::Ok;
        };
        // A quarter of a frame of slack, so a source at exactly the frame
        // rate keeps every frame despite jitter.
        let min_gap = 1_000_000_000 / u64::from(fps.load(Ordering::Relaxed).max(1)) * 3 / 4;
        let mut last = last.lock().unwrap();
        if let Some(l) = *last
            && pts >= l
            && pts - l < min_gap
        {
            return gst::PadProbeReturn::Drop;
        }
        *last = Some(pts);
        gst::PadProbeReturn::Ok
    });
}

/// Opens a source. For the portal this shows the system dialog, unless the
/// restore token is still valid.
///
/// `copy`: copy each frame out of PipeWire's buffer at once (pipewiresrc
/// `always-copy`), for encoders that take frames in system memory. PipeWire
/// then shares its frames in shared memory, and the compositor's pool is
/// small (KWin: 4 buffers): holding them while frames wait in queues and get
/// converted makes the compositor skip frames (30 instead of 60 fps).
/// Encoders on the GPU get DMA-BUF frames and copy them on the GPU, right
/// after the capture (see `Candidate::capture_copy_description`).
pub async fn open(source: &VideoSource, fps: u32, copy: bool) -> anyhow::Result<Capture> {
    let capture = open_source(source, fps, copy).await?;
    capture.set_fps(fps);
    if let Some(pad) = capture.bin.static_pad("src") {
        limit_frame_rate(&pad, capture.fps.clone());
    }
    Ok(capture)
}

async fn open_source(source: &VideoSource, fps: u32, copy: bool) -> anyhow::Result<Capture> {
    let tail = capture_tail();
    // A pipewiresrc option: Linux only.
    #[cfg(target_os = "linux")]
    let copy = if copy { " always-copy=true" } else { "" };
    #[cfg(not(target_os = "linux"))]
    let _ = copy;
    match source {
        VideoSource::Test => Ok(Capture::plain(bin_from(&format!(
            "videotestsrc is-live=true pattern=ball ! capsfilter name=rate caps=video/x-raw,width=1920,height=1080,framerate={fps}/1"
        ))?)),
        #[cfg(target_os = "linux")]
        VideoSource::Portal {
            restore_token,
            remember,
        } => portal::open(restore_token.as_deref(), *remember, tail, copy).await,
        #[cfg(target_os = "linux")]
        VideoSource::PipeWire { target } => Ok(Capture::plain(bin_from(&format!(
            "pipewiresrc target-object={target} do-timestamp=true keepalive-time=500{copy} ! {tail}"
        ))?)),
        #[cfg(target_os = "linux")]
        VideoSource::X11 { window } => {
            let xid = window.map(|w| format!(" xid={w}")).unwrap_or_default();
            Ok(Capture::plain(bin_from(&format!(
                "ximagesrc use-damage=false show-pointer=true{xid} ! {tail}"
            ))?))
        }
        #[cfg(windows)]
        VideoSource::Monitor(i) => Ok(Capture::plain(screen_bin(
            &format!("monitor-index={i}"),
            windows::any_advanced_color(),
            fps,
            tail,
        )?)),
        #[cfg(windows)]
        VideoSource::MonitorHandle(h) => Ok(Capture::plain(screen_bin(
            &format!("monitor-handle={h}"),
            windows::advanced_color(*h as usize as _),
            fps,
            tail,
        )?)),
        #[cfg(windows)]
        VideoSource::Window(hwnd) => Ok(Capture::plain(follow_input_size(bin_from(&format!(
            "d3d11screencapturesrc capture-api=wgc show-cursor=true window-handle={hwnd} ! {} ! {} ! {tail}",
            rate_filter(fps),
            REPEAT_FRAMES
        ))?))),
    }
}

#[cfg(windows)]
pub mod windows;

#[cfg(target_os = "linux")]
mod portal {
    use super::{Arc, Cancelled, Capture, bin_from};
    use anyhow::{Context, bail};
    use ashpd::desktop::PersistMode;
    use ashpd::desktop::ResponseError;
    use ashpd::desktop::screencast::{CursorMode, Screencast, SelectSourcesOptions, SourceType};
    use std::os::fd::{AsRawFd, OwnedFd};

    /// Keeps the portal session and the PipeWire connection open. Dropped,
    /// it closes the session (ashpd does not), which ends the sharing and
    /// the system's indicator of it.
    struct Session {
        _fd: OwnedFd,
        session: Option<ashpd::desktop::Session<Screencast>>,
        runtime: Option<tokio::runtime::Handle>,
    }

    impl Drop for Session {
        fn drop(&mut self) {
            let (Some(session), Some(runtime)) = (self.session.take(), &self.runtime) else {
                return;
            };
            runtime.spawn(async move {
                if let Err(e) = session.close().await {
                    tracing::warn!("closing the screen-sharing session failed: {e}");
                }
            });
        }
    }

    pub async fn open(
        restore_token: Option<&str>,
        remember: bool,
        tail: &str,
        copy: &str,
    ) -> anyhow::Result<Capture> {
        let proxy = Screencast::new()
            .await
            .context("the screen-sharing portal is not available")?;
        let session = proxy.create_session(Default::default()).await?;
        proxy
            .select_sources(
                &session,
                SelectSourcesOptions::default()
                    .set_cursor_mode(CursorMode::Embedded)
                    .set_sources(SourceType::Monitor | SourceType::Window)
                    .set_multiple(false)
                    .set_restore_token(restore_token)
                    .set_persist_mode(if remember {
                        PersistMode::ExplicitlyRevoked
                    } else {
                        PersistMode::Application
                    }),
            )
            .await?
            .response()
            .map_err(cancelled)
            .context("choosing what to share")?;
        let streams = proxy
            .start(&session, None, Default::default())
            .await?
            .response()
            .map_err(cancelled)
            .context("starting to share")?;
        let Some(stream) = streams.streams().first() else {
            bail!("nothing was chosen to share");
        };
        let node = stream.pipe_wire_node_id();
        let restore_token = streams.restore_token().map(str::to_owned);
        let fd = proxy
            .open_pipe_wire_remote(&session, Default::default())
            .await?;

        // keepalive-time repeats the last frame when the screen does not
        // change, so a viewer asking for a keyframe never waits long.
        let bin = bin_from(&format!(
            "pipewiresrc fd={} path={node} do-timestamp=true keepalive-time=500{copy} ! {tail}",
            fd.as_raw_fd()
        ))?;
        Ok(Capture {
            bin,
            restore_token,
            fps: Arc::default(),
            rate: None,
            _keep: Box::new(Session {
                _fd: fd,
                session: Some(session),
                runtime: tokio::runtime::Handle::try_current().ok(),
            }),
        })
    }

    /// A dialog the user closed becomes `Cancelled`.
    fn cancelled(e: ashpd::Error) -> anyhow::Error {
        match e {
            ashpd::Error::Response(ResponseError::Cancelled) => Cancelled.into(),
            e => e.into(),
        }
    }
}

/// Whether a source element exists, for messages about missing plugins.
pub fn element_available(name: &str) -> bool {
    gst::ElementFactory::find(name).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A source negotiating like pipewiresrc, whose formats leave out the
    /// pixel aspect ratio: it intersects them with what downstream accepts
    /// and fixates the result. Then through the capture tail (or not) and
    /// the converter in front of a software encoder, scaled to 720p.
    /// Returns the size that comes out, or the error.
    fn convert(
        cand: &'static crate::encoder::Candidate,
        height: Option<u32>,
        with_tail: bool,
    ) -> anyhow::Result<(u32, u32)> {
        crate::init()?;
        let upload = cand.upload_description(height);
        let tail = if with_tail {
            format!("{} ! ", capture_tail())
        } else {
            String::new()
        };
        let desc =
            format!("appsrc name=src is-live=true format=time ! {tail}{upload} ! appsink name=out");
        let pipeline = gst::parse::launch(&desc)?
            .downcast::<gst::Pipeline>()
            .unwrap();
        let src = pipeline
            .by_name("src")
            .unwrap()
            .downcast::<gst_app::AppSrc>()
            .unwrap();
        let out = pipeline
            .by_name("out")
            .unwrap()
            .downcast::<gst_app::AppSink>()
            .unwrap();

        // gst_pipewire_src_negotiate: possible formats, intersected with
        // the peer's caps, fixated. KWin's, as logged on a 2560x1600 screen.
        let formats: gst::Caps =
            "video/x-raw,format=BGRA,width=2560,height=1600,framerate=0/1,max-framerate=60/1"
                .parse()?;
        let peer = src
            .static_pad("src")
            .unwrap()
            .peer_query_caps(Some(&formats));
        let mut caps = formats.intersect(&peer);
        caps.fixate();
        src.set_caps(Some(&caps));

        pipeline.set_state(gst::State::Playing)?;
        for i in 0..3u64 {
            let mut buf = gst::Buffer::with_size(2560 * 1600 * 4)?;
            buf.get_mut()
                .unwrap()
                .set_pts(gst::ClockTime::from_mseconds(i * 16));
            let _ = src.push_buffer(buf);
        }
        let sample = out.try_pull_sample(gst::ClockTime::from_seconds(2));
        let error = pipeline
            .bus()
            .unwrap()
            .pop_filtered(&[gst::MessageType::Error]);
        let _ = pipeline.set_state(gst::State::Null);
        if let Some(msg) = error
            && let gst::MessageView::Error(e) = msg.view()
        {
            anyhow::bail!(
                "{} (caps {caps})",
                e.debug()
                    .map(|d| d.to_string())
                    .unwrap_or_else(|| e.error().to_string())
            );
        }
        let caps = sample
            .ok_or_else(|| anyhow::anyhow!("no frame"))?
            .caps()
            .unwrap()
            .to_owned();
        let info = gst_video::VideoInfo::from_caps(&caps)?;
        Ok((info.width(), info.height()))
    }

    #[test]
    fn open_pixel_aspect_ratio_is_square() {
        crate::init().unwrap();
        let x264 = crate::encoder::Candidate::by_factory("x264enc").unwrap();
        // Without the tail, the converter fails the way the app did.
        let err = convert(x264, Some(1080), false).unwrap_err().to_string();
        assert!(err.contains("integer overflow"), "{err}");
        // With it, each converter this machine has scales 2560x1600 by its
        // height (x264 and OpenH264 share the software one).
        let mut tried = 0;
        for name in ["x264enc", "vah264enc", "nvh264enc"] {
            let Some(cand) =
                crate::encoder::Candidate::by_factory(name).filter(|c| c.probe().is_ok())
            else {
                continue;
            };
            tried += 1;
            for (height, want) in [
                (Some(1080), (1728, 1080)),
                (Some(720), (1152, 720)),
                (None, (2560, 1600)),
            ] {
                let got = convert(cand, height, true)
                    .unwrap_or_else(|e| panic!("{name} at {height:?}: {e:#}"));
                assert_eq!(got, want, "{name} at {height:?}");
            }
        }
        assert!(tried > 0);
    }

    /// A source that makes frames at the frame rate it negotiates, like
    /// d3d11screencapturesrc on Windows, where the capture feeds the
    /// encoder directly: the test source. Its frames' caps say the stream's
    /// frame rate, also after `set_fps` changed it while running (the
    /// source negotiated again). Not the number of frames: a slow machine
    /// draws fewer than asked, then catches up in bursts.
    #[test]
    fn a_source_follows_the_frame_rate() {
        crate::init().unwrap();
        let capture = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(open(&VideoSource::Test, 60, false))
            .unwrap();
        let pipeline = gst::Pipeline::new();
        let sink = gst::ElementFactory::make("fakesink")
            .property("sync", false)
            .build()
            .unwrap();
        pipeline
            .add_many([capture.bin.upcast_ref(), &sink])
            .unwrap();
        capture.bin.link(&sink).unwrap();
        let pad = sink.static_pad("sink").unwrap();
        // The frame rate the frames' caps say, once it is `want` (or after
        // five seconds).
        let rate = |want: i32| {
            let mut rate = None;
            for _ in 0..50 {
                rate = pad
                    .current_caps()
                    .and_then(|c| c.structure(0)?.get::<gst::Fraction>("framerate").ok());
                if rate == Some(gst::Fraction::new(want, 1)) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            rate
        };
        pipeline.set_state(gst::State::Playing).unwrap();
        let at_60 = rate(60);
        capture.set_fps(30);
        let at_30 = rate(30);
        let _ = pipeline.set_state(gst::State::Null);
        assert_eq!(at_60, Some(gst::Fraction::new(60, 1)));
        assert_eq!(at_30, Some(gst::Fraction::new(30, 1)));
    }

    #[test]
    fn frame_rate_is_limited_by_timestamps() {
        crate::init().unwrap();
        let pipeline = gst::parse::launch(
            "appsrc name=src format=time caps=video/x-raw,format=BGRx,width=64,height=64,framerate=0/1 \
             ! fakesink name=out sync=false signal-handoffs=true",
        )
        .unwrap()
        .downcast::<gst::Pipeline>()
        .unwrap();
        let src = pipeline
            .by_name("src")
            .unwrap()
            .downcast::<gst_app::AppSrc>()
            .unwrap();
        limit_frame_rate(
            &src.static_pad("src").unwrap(),
            Arc::new(AtomicU32::new(60)),
        );
        let kept = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
        let k = kept.clone();
        pipeline
            .by_name("out")
            .unwrap()
            .connect("handoff", false, move |_| {
                k.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                None
            });
        pipeline.set_state(gst::State::Playing).unwrap();
        // 200 frames 5 ms apart: a 200 Hz source for one second.
        for i in 0..200u64 {
            let mut buf = gst::Buffer::with_size(64 * 64 * 4).unwrap();
            buf.get_mut()
                .unwrap()
                .set_pts(gst::ClockTime::from_mseconds(i * 5));
            src.push_buffer(buf).unwrap();
        }
        src.end_of_stream().unwrap();
        let _ = pipeline
            .bus()
            .unwrap()
            .timed_pop_filtered(gst::ClockTime::from_seconds(5), &[gst::MessageType::Eos]);
        let _ = pipeline.set_state(gst::State::Null);
        // Every third frame (15 ms apart) passes the 12.5 ms minimum gap.
        let kept = kept.load(std::sync::atomic::Ordering::Relaxed);
        assert!((60..=70).contains(&kept), "kept {kept} of 200");
    }
}
