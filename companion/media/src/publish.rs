//! The publishing pipeline: capture, conversion, encoding and WHIP.
//!
//! Encoding happens here rather than inside whipclientsink, so the app picks
//! the encoder (with fallbacks), configures it for live streaming and
//! changes its bitrate while live. whipclientsink only packetizes and sends;
//! viewers' keyframe requests (PLI) reach the encoder as force-key-unit
//! events through it.

use anyhow::{Context, anyhow};
use gst::glib;
use gst::prelude::*;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::audio::AudioCapture;
use crate::capture::Capture;
use crate::encoder::{self, Candidate, Codec, Profile};
use crate::frames::FrameClock;
use crate::low::{LowCtl, LowSettings, LowState};

/// Where to publish: a WHIP endpoint and its Bearer token.
#[derive(Clone, Debug)]
pub struct Endpoint {
    pub url: String,
    pub token: String,
}

/// Video settings.
#[derive(Clone, Copy, Debug)]
pub struct VideoSettings {
    pub bitrate_kbps: u32,
    pub fps: u32,
    /// Scale to this height, keeping the aspect ratio; None keeps the
    /// source's size.
    pub height: Option<u32>,
    pub keyframe_secs: u32,
}

/// Opus bitrate: transparent for game and music audio in stereo.
const AUDIO_BITRATE: i32 = 128_000;

/// A running publisher.
pub struct Publisher {
    pipeline: gst::Pipeline,
    encoder: gst::Element,
    pub encoder_info: &'static Candidate,
    capture: Capture,
    /// The converter in front of the encoder; its capsfilter "size" sets
    /// the encoded size.
    upload: gst::Bin,
    video_tee: gst::Element,
    /// What the stream is encoded at now (see `set_video`).
    height: Option<u32>,
    fps: u32,
    audio: Option<AudioCapture>,
    low: Option<LowCtl>,
    /// The capture's own pipeline and the frame clock (not on Windows yet:
    /// D3D11 frames would need the device shared between the pipelines).
    frames: Option<FrameClock>,
    /// The stream's WebRTC session.
    session: Session,
}

impl Publisher {
    /// Builds the pipeline; `start` sets it playing.
    pub fn new(
        capture: Capture,
        audio: Option<AudioCapture>,
        encoder_info: &'static Candidate,
        video: VideoSettings,
        endpoint: &Endpoint,
        low: Option<LowSettings>,
    ) -> anyhow::Result<Self> {
        let pipeline = gst::Pipeline::with_name("cupstream");

        let sink = gst::ElementFactory::make("whipclientsink")
            .name("whip")
            .build()
            .context("whipclientsink is missing; call cupstream_media::init() first")?;
        let signaller = sink.property::<glib::Object>("signaller");
        signaller.set_property("whip-endpoint", &endpoint.url);
        signaller.set_property("auth-token", &endpoint.token);
        // The encoder is ours; MediaMTX answers with its own candidates, so
        // no STUN server is contacted.
        sink.set_property_from_str("congestion-control", "disabled");
        sink.set_property("stun-server", None::<String>);
        let session = watch_session(&sink);
        crate::without_upnp(&sink);
        pipeline.add(&sink)?;

        // Video: capture, a queue that drops frames rather than adding
        // latency when the encoder falls behind, upload and conversion,
        // encoder, parser.
        let queue = gst::ElementFactory::make("queue")
            .property_from_str("leaky", "downstream")
            .property("max-size-buffers", 2u32)
            .property("max-size-time", 0u64)
            .property("max-size-bytes", 0u32)
            .build()?;
        let upload =
            gst::parse::bin_from_description(&encoder_info.upload_description(video.height), true)?;
        let enc = encoder_info.make(&encoder::Settings {
            bitrate_kbps: video.bitrate_kbps,
            fps: video.fps,
            keyframe_secs: video.keyframe_secs,
        })?;
        let caps = gst::ElementFactory::make("capsfilter")
            .property("caps", encoder_info.output_caps(Profile::Best))
            .build()?;
        let parse = match encoder_info.codec {
            Codec::H264 => gst::ElementFactory::make("h264parse")
                .property("config-interval", -1i32)
                .build()?,
            Codec::Av1 => gst::ElementFactory::make("av1parse").build()?,
        };
        // The capture feeds the stream and, later, its low-quality version.
        let video_tee = gst::ElementFactory::make("tee")
            .name("video-tee")
            .property("allow-not-linked", true)
            .build()?;
        let copy = encoder_info.copy_description().map(copy_bin).transpose()?;
        let frames = if cfg!(windows) {
            None
        } else {
            // Frames cross from the capture's pipeline as GL textures.
            #[cfg(target_os = "linux")]
            let contexts = if encoder_info.shares_gl() {
                crate::gl::shared_contexts()?
            } else {
                vec![]
            };
            #[cfg(not(target_os = "linux"))]
            let contexts = vec![];
            for c in &contexts {
                pipeline.set_context(c);
            }
            Some(FrameClock::new(
                &capture.bin,
                encoder_info.capture_copy_description(),
                encoder_info.capture_caps(),
                contexts,
                video.fps,
                pipeline.bus().expect("pipelines have a bus"),
            )?)
        };
        // Where the publishing pipeline's video comes from: the frame clock,
        // or the capture itself.
        let video_in: gst::Element = match &frames {
            Some(f) => f.source.clone().upcast(),
            None => capture.bin.clone().upcast(),
        };
        let capture_out: gst::Element = match &copy {
            Some(c) => c.clone().upcast(),
            None => video_in.clone(),
        };
        pipeline.add_many([
            &video_in,
            &video_tee,
            &queue,
            upload.upcast_ref(),
            &enc,
            &caps,
            &parse,
        ])?;
        if let Some(copy) = &copy {
            pipeline.add(copy)?;
            video_in.link(copy)?;
        }
        gst::Element::link_many([
            &capture_out,
            &video_tee,
            &queue,
            upload.upcast_ref(),
            &enc,
            &caps,
            &parse,
            &sink,
        ])?;
        log_keyframe_requests(&enc);
        keep_caps_stable(&parse);
        if let (Some(size), Some(input)) = (upload.by_name("size"), upload.static_pad("sink")) {
            lock_size(&input, size, video.height);
        }

        if let Some(audio) = &audio {
            let queue = gst::ElementFactory::make("queue").build()?;
            let opus = gst::ElementFactory::make("opusenc")
                .property("bitrate", AUDIO_BITRATE)
                .property("inband-fec", true)
                .property_from_str("frame-size", "10")
                .build()?;
            // Encoded once; the low-quality version sends the same Opus.
            let audio_tee = gst::ElementFactory::make("tee")
                .name("audio-tee")
                .property("allow-not-linked", true)
                .build()?;
            let out = gst::ElementFactory::make("queue").build()?;
            pipeline.add_many([audio.bin.upcast_ref(), &queue, &opus, &audio_tee, &out])?;
            gst::Element::link_many([
                audio.bin.upcast_ref(),
                &queue,
                &opus,
                &audio_tee,
                &out,
                &sink,
            ])?;
        }

        let low = low.map(|settings| {
            let ctl = LowCtl::new(
                &pipeline,
                video_tee.clone(),
                pipeline.by_name("audio-tee"),
                encoder_info,
                settings,
            );
            ctl.start_when_connected(&sink);
            ctl
        });

        Ok(Self {
            pipeline,
            encoder: enc,
            encoder_info,
            capture,
            upload,
            video_tee,
            height: video.height,
            fps: video.fps,
            audio,
            low,
            frames,
            session,
        })
    }

    pub fn start(&self) -> anyhow::Result<()> {
        // Hand frames to the network as soon as they are encoded. Left to
        // itself the pipeline configures its sinks with the latency its
        // elements report (about 50 ms here), and whipclientsink's input
        // (a clocksync and an appsink) holds every frame that long. That
        // only delays the stream, and with the leaky queue before the
        // encoder holding two frames, it also drops every frame beyond
        // two per hold: about 30 fps of a 60 fps capture.
        self.pipeline.set_latency(Some(gst::ClockTime::ZERO));
        // Off the async runtime, like stop: a sink that fails to start
        // cleans up inside this call.
        let pipeline = &self.pipeline;
        let started =
            std::thread::scope(|s| s.spawn(|| pipeline.set_state(gst::State::Playing)).join());
        if !matches!(started, Ok(Ok(_))) {
            // The element that refused posted why.
            let why = self
                .bus()
                .iter_filtered(&[gst::MessageType::Error])
                .find_map(|msg| match msg.view() {
                    gst::MessageView::Error(e) => Some(format!(
                        "{}: {}",
                        msg.src().map(|s| s.name().to_string()).unwrap_or_default(),
                        e.error()
                    )),
                    _ => None,
                });
            self.stop();
            return Err(anyhow!(
                "the pipeline did not start ({})",
                why.as_deref().unwrap_or("no reason given")
            ));
        }
        if let Some(frames) = &self.frames
            && let Err(e) = frames.start(&self.pipeline)
        {
            self.stop();
            return Err(e);
        }
        if let Some(sink) = self.pipeline.by_name("whip") {
            keyframes_until_connected(&sink, &self.encoder);
        }
        Ok(())
    }

    /// Sorts out an error from the bus: errors of the low-quality version
    /// are handled here (it is removed and tried again) and give None; any
    /// other error stops the stream and is returned. The loss of the
    /// stream's WebRTC session is one ([`session_lost`]).
    pub fn check(&self, msg: &gst::Message) -> Option<String> {
        let gst::MessageView::Error(e) = msg.view() else {
            return None;
        };
        if self.low.as_ref().is_some_and(|l| l.handle_error(msg)) {
            return None;
        }
        // Name the element: the GStreamer message alone rarely says which.
        let src = msg.src().map(|s| s.name().to_string()).unwrap_or_default();
        Some(match e.debug() {
            Some(debug) => format!("{src}: {} ({debug})", e.error()),
            None => format!("{src}: {}", e.error()),
        })
    }

    /// Where the low-quality version stands; None when none is published.
    pub fn low_state(&self) -> Option<LowState> {
        self.low.as_ref().map(LowCtl::state)
    }
    pub fn bus(&self) -> gst::Bus {
        self.pipeline.bus().expect("pipelines have a bus")
    }

    /// Changes the video bitrate while live.
    pub fn set_bitrate(&self, kbps: u32) {
        encoder::set_bitrate(&self.encoder, kbps);
    }

    /// The size the stream is encoded at: None until the first frame fixed
    /// it (see `lock_size`). Another source (`switch_capture`) changes it
    /// with its first frame, the quality (`set_video`) at once; a resized
    /// window does not.
    pub fn encoded_size(&self) -> Option<(u32, u32)> {
        encoded_size(&self.upload.by_name("size")?)
    }

    /// The automatic bitrate for the size and frame rate encoded now (see
    /// [`encoder::auto_bitrate`]); None until the first frame.
    pub fn auto_bitrate(&self) -> Option<u32> {
        let (w, h) = self.encoded_size()?;
        Some(encoder::auto_bitrate(
            self.encoder_info.codec,
            w,
            h,
            self.fps,
        ))
    }

    /// Shares another source while live, in the same session: viewers see
    /// the new source without reconnecting. The encoded size is fitted to
    /// the new source's first frame (and the stream's height), like the
    /// first source's.
    pub fn switch_capture(&mut self, capture: Capture) -> anyhow::Result<()> {
        capture.set_fps(self.fps);
        let refit = {
            let size = self.upload.by_name("size");
            let height = self.height;
            let low = self.low.clone();
            move |caps: &gst::CapsRef| {
                if let Some(size) = &size {
                    fit_size(size, caps, height);
                }
                if let Some(low) = &low {
                    low.refit(caps);
                }
            }
        };
        match &self.frames {
            Some(frames) => frames.switch(&capture.bin, move |caps| refit(caps))?,
            None => self.replace_capture_bin(&capture.bin, refit)?,
        }
        // The old capture stopped; its portal session can end.
        self.capture = capture;
        Ok(())
    }

    /// Without the frame clock (Windows): the new capture bin takes the old
    /// one's place in the pipeline. The old one stops first, since a
    /// running source whose pad gets unlinked fails the stream; the encoder
    /// gets no frames for that moment. Should the new one not link, the old
    /// one is put back. A new one that fails to start posts its error, and
    /// the stream reconnects with the old source.
    fn replace_capture_bin(
        &self,
        bin: &gst::Bin,
        refit: impl Fn(&gst::CapsRef) + Send + Sync + 'static,
    ) -> anyhow::Result<()> {
        let old = self.capture.bin.clone();
        self.pipeline.add(bin)?;
        std::thread::scope(|s| {
            s.spawn(|| {
                let _ = old.set_state(gst::State::Null);
            });
        });
        old.unlink(&self.video_tee);
        if let Err(e) = bin.link(&self.video_tee) {
            let _ = self.pipeline.remove(bin);
            let _ = old.link(&self.video_tee);
            let _ = old.sync_state_with_parent();
            return Err(e).context("linking the new capture");
        }
        let _ = self.pipeline.remove(&old);
        if let Some(pad) = bin.static_pad("src") {
            pad.add_probe(gst::PadProbeType::BUFFER, move |pad, _| {
                if let Some(caps) = pad.current_caps() {
                    refit(&caps);
                }
                gst::PadProbeReturn::Remove
            });
        }
        bin.sync_state_with_parent()
            .context("starting the new capture")?;
        Ok(())
    }

    /// Changes the resolution (the height to scale to; None keeps the
    /// source's size) and the frame rate while live. The low-quality
    /// version keeps its own.
    pub fn set_video(&mut self, height: Option<u32>, fps: u32) {
        self.height = height;
        self.fps = fps;
        self.capture.set_fps(fps);
        if let Some(frames) = &self.frames {
            frames.set_fps(fps);
        }
        if let (Some(size), Some(caps)) = (
            self.upload.by_name("size"),
            self.upload
                .static_pad("sink")
                .and_then(|p| p.current_caps()),
        ) {
            fit_size(&size, &caps, height);
        }
    }

    pub fn audio(&self) -> Option<&AudioCapture> {
        self.audio.as_ref()
    }

    /// After `start`: Some(Ok) once the server receives the stream (its RTCP
    /// reports arrive), Some(Err) with the error (as `check` gives it) when
    /// it failed first, None while neither. Takes the errors off the bus.
    pub fn poll_connected(&self) -> Option<Result<(), String>> {
        if self.session.connected.load(Ordering::SeqCst) {
            return Some(Ok(()));
        }
        let bus = self.bus();
        while let Some(msg) = bus.pop_filtered(&[gst::MessageType::Error]) {
            if let Some(e) = self.check(&msg) {
                return Some(Err(e));
            }
        }
        None
    }

    /// Stops publishing without ending the stream, to publish to it again:
    /// whipclientsink drops its sessions without the WHIP DELETE, which the
    /// server takes for the end of the stream (and which can take seconds
    /// when the server is unreachable). The server closes the sessions when
    /// the next ones arrive, or when MediaMTX notices they are gone, and
    /// keeps the stream a while for the publisher to come back.
    pub fn stop_without_ending(&self) {
        self.session.over.store(true, Ordering::SeqCst);
        if let Some(low) = &self.low {
            low.stop();
        }
        for name in ["whip", "whip-low"] {
            if let Some(sink) = self.pipeline.by_name(name) {
                // As when the server ended it: whipclientsink's one session.
                sink.property::<glib::Object>("signaller")
                    .emit_by_name::<bool>("session-ended", &[&"unique"]);
            }
        }
        self.stop();
    }

    /// Stops publishing; whipclientsink ends the WHIP session (DELETE).
    ///
    /// The state change runs on its own thread: whipclientsink ends the
    /// session with its own async runtime and must not be stopped from
    /// inside another one (the app's and the CLI's tokio).
    pub fn stop(&self) {
        if let Some(low) = &self.low {
            low.stop();
        }
        if let Some(frames) = &self.frames {
            frames.stop();
        }
        let pipeline = &self.pipeline;
        std::thread::scope(|s| {
            s.spawn(|| {
                let _ = pipeline.set_state(gst::State::Null);
            });
        });
    }

    /// Writes a Graphviz file of the pipeline (GST_DEBUG_DUMP_DOT_DIR).
    pub fn dump_dot(&self, name: &str) {
        self.pipeline
            .debug_to_dot_file_with_ts(gst::DebugGraphDetails::all(), name);
    }
}

impl Drop for Publisher {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Marks the errors `watch_session` posts.
const SESSION_LOST: &str = "cupstream-session-lost";

/// How long a session may go without RTCP from the server before it counts
/// as lost, at least. MediaMTX sends a receiver report every second.
const RTCP_TIMEOUT: Duration = Duration::from_secs(5);

/// How long a new session may take to get the server's first report.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// Whether an error from the bus says a WebRTC session was lost (the server
/// or the network went away) rather than the pipeline failing: publishing
/// again may work.
pub fn session_lost(msg: &gst::Message) -> bool {
    match msg.view() {
        gst::MessageView::Error(e) => e.details().is_some_and(|d| d.name() == SESSION_LOST),
        _ => false,
    }
}

/// What `watch_session` knows of a sink's WebRTC session.
#[derive(Clone, Default)]
pub(crate) struct Session {
    /// The server's RTCP reports arrive: it receives the stream.
    connected: Arc<AtomicBool>,
    /// The session ended, or was given up: nothing more to report.
    over: Arc<AtomicBool>,
}

/// whipclientsink posts no error when its WebRTC session dies. When the
/// connection fails, it ends the session (the WHIP DELETE) and then sits
/// idle; when the server goes away, it only notices once ICE consent runs
/// out, after about 30 seconds, past the server's grace for reconnecting
/// (15 s). This posts an error from the sink, marked for
/// [`session_lost`], when the session is removed (which a deliberate stop
/// does not do), when the server's RTCP stops (none for `RTCP_TIMEOUT`, or
/// three times the longest gap between two reports so far), or when none
/// came in `CONNECT_TIMEOUT` (whipclientsink also ends sessions that fail
/// to negotiate without saying so).
pub(crate) fn watch_session(sink: &gst::Element) -> Session {
    let session = Session::default();
    let over = session.over.clone();
    let report = move |sink: &gst::Element, why: &str| {
        if over.swap(true, Ordering::SeqCst) {
            return;
        }
        let msg = gst::message::Error::builder(gst::ResourceError::Write, why)
            .details(gst::Structure::new_empty(SESSION_LOST))
            .src(sink)
            .build();
        let _ = sink.post_message(msg);
    };
    let report = Arc::new(report);
    let removed = report.clone();
    sink.connect("consumer-removed", false, move |args| {
        if let Some(sink) = args.first().and_then(|v| v.get::<gst::Element>().ok()) {
            removed(&sink, "the WebRTC session ended");
        }
        None
    });
    let s = session.clone();
    sink.connect("consumer-added", false, move |args| {
        let sink = args.first()?.get::<gst::Element>().ok()?;
        let webrtcbin = args.get(2)?.get::<gst::Element>().ok()?;
        let rtpbin = webrtcbin.downcast_ref::<gst::Bin>()?.by_name("rtpbin")?;
        // When the last report came, and the longest gap between two.
        let rtcp = Arc::new(Mutex::new(None::<(Instant, Duration)>));
        let (r, connected) = (rtcp.clone(), s.connected.clone());
        rtpbin.connect("on-ssrc-active", false, move |_| {
            let mut rtcp = r.lock().unwrap();
            let now = Instant::now();
            let gap = rtcp.map_or(Duration::ZERO, |(last, gap)| gap.max(now - last));
            *rtcp = Some((now, gap));
            connected.store(true, Ordering::SeqCst);
            None
        });
        let (sink, webrtcbin) = (sink.downgrade(), webrtcbin.downgrade());
        let (report, over) = (report.clone(), s.over.clone());
        let started = Instant::now();
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(Duration::from_millis(500));
                // Ended, stopped or stopping: nothing to watch.
                let (Some(sink), Some(_webrtcbin)) = (sink.upgrade(), webrtcbin.upgrade()) else {
                    return;
                };
                if over.load(Ordering::SeqCst) || sink.current_state() != gst::State::Playing {
                    return;
                }
                let Some((last, gap)) = *rtcp.lock().unwrap() else {
                    if started.elapsed() > CONNECT_TIMEOUT {
                        report(&sink, "no RTCP from the server");
                        return;
                    }
                    continue;
                };
                let silent = last.elapsed();
                if silent > RTCP_TIMEOUT.max(gap * 3) {
                    report(
                        &sink,
                        &format!("no RTCP from the server for {} s", silent.as_secs()),
                    );
                    return;
                }
            }
        });
        None
    });
    session
}

/// Before the WHIP session exists, whipclientsink inspects the stream and
/// waits for a keyframe, which with a long keyframe interval takes seconds.
/// Ask for one every 250 ms until the session is up and MediaMTX asks
/// itself.
pub(crate) fn keyframes_until_connected(sink: &gst::Element, encoder: &gst::Element) {
    let connected = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let c = connected.clone();
    sink.connect("consumer-added", false, move |_| {
        c.store(true, std::sync::atomic::Ordering::Relaxed);
        None
    });
    let Some(pad) = encoder.static_pad("src") else {
        return;
    };
    let pad = pad.downgrade();
    std::thread::spawn(move || {
        for _ in 0..120 {
            if connected.load(std::sync::atomic::Ordering::Relaxed) {
                return;
            }
            let Some(pad) = pad.upgrade() else { return };
            pad.send_event(
                gst_video::UpstreamForceKeyUnitEvent::builder()
                    .all_headers(true)
                    .build(),
            );
            drop(pad);
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
    });
}

/// whipclientsink cannot renegotiate: of the encoded caps, only the size
/// and frame rate may change while live. Some parsers (h264parse in
/// GStreamer 1.24) first pass the encoder's caps on and add these fields
/// once they parsed the SPS; they are dropped so both caps are the same.
/// A larger size or frame rate also raises the H.264 level, which
/// whipclientsink refuses, so the caps keep the first level.
pub(crate) fn keep_caps_stable(parse: &gst::Element) {
    const ADDED_LATER: [&str; 4] = [
        "coded-picture-structure",
        "chroma-format",
        "bit-depth-luma",
        "bit-depth-chroma",
    ];
    let Some(pad) = parse.static_pad("src") else {
        return;
    };
    let level = std::sync::Mutex::new(None::<String>);
    pad.add_probe(gst::PadProbeType::EVENT_DOWNSTREAM, move |_, info| {
        if let Some(gst::PadProbeData::Event(ev)) = &mut info.data
            && let gst::EventView::Caps(c) = ev.view()
        {
            let mut caps = c.caps().to_owned();
            let mut level = level.lock().unwrap();
            for s in caps.make_mut().iter_mut() {
                s.remove_fields(ADDED_LATER);
                match (&*level, s.get::<String>("level")) {
                    (Some(first), Ok(_)) => s.set("level", first.as_str()),
                    (None, Ok(l)) => *level = Some(l),
                    _ => {}
                }
            }
            *ev = gst::event::Caps::new(&caps);
        }
        gst::PadProbeReturn::Ok
    });
}

/// The size to encode a `width`x`height` source at: scaled to `height`
/// when given and smaller (never up), keeping the aspect ratio, and
/// rounded down to even numbers. 4:2:0 H.264 needs even dimensions, and
/// screens are not always even: 2560x1600 at a 1.5 scale is 1707x1067,
/// which x264 refuses and VA-API cannot fixate.
pub(crate) fn output_size(width: u32, height: u32, target_height: Option<u32>) -> (u32, u32) {
    let (w, h) = match target_height {
        Some(t) if t < height => {
            let w = (u64::from(width) * u64::from(t) + u64::from(height) / 2) / u64::from(height);
            (w as u32, t)
        }
        _ => (width, height),
    };
    ((w & !1).max(2), (h & !1).max(2))
}

/// Sets the capsfilter `size` after the converter to the size
/// [`output_size`] computes for a source with these caps. False when the
/// caps have no usable size.
pub(crate) fn fit_size(
    size: &gst::Element,
    source: &gst::CapsRef,
    target_height: Option<u32>,
) -> bool {
    let dims = source
        .structure(0)
        .and_then(|s| Some((s.get::<i32>("width").ok()?, s.get::<i32>("height").ok()?)));
    let Some((w, h)) = dims.filter(|(w, h)| *w > 0 && *h > 0) else {
        return false;
    };
    let (w, h) = output_size(w as u32, h as u32, target_height);
    let mut caps = size.property::<gst::Caps>("caps");
    if let Some(st) = caps.make_mut().structure_mut(0) {
        if st.get::<i32>("width") == Ok(w as i32) && st.get::<i32>("height") == Ok(h as i32) {
            return true;
        }
        st.set("width", w as i32);
        st.set("height", h as i32);
    }
    tracing::debug!("encoding {w}x{h}");
    size.set_property("caps", caps);
    true
}

/// The copy after the capture (see `Candidate::copy_description`), held to
/// the size of what comes in. Left to negotiate, vapostproc scales to what
/// the converter after it prefers, the encoded size at the start, and the
/// converter then only passes frames on: the encoded size could not change
/// while live, and a larger size would be scaled up from the smaller one.
fn copy_bin(desc: &str) -> anyhow::Result<gst::Bin> {
    let bin = gst::parse::bin_from_description(desc, true)?;
    if let (Some(size), Some(input)) = (bin.by_name("size"), bin.static_pad("sink")) {
        input.add_probe(gst::PadProbeType::EVENT_DOWNSTREAM, move |_, info| {
            if let Some(gst::PadProbeData::Event(ev)) = &info.data
                && let gst::EventView::Caps(c) = ev.view()
            {
                fit_size(&size, c.caps(), None);
            }
            gst::PadProbeReturn::Ok
        });
    }
    Ok(bin)
}

/// The size the capsfilter `size` after the converter asks for: None
/// until [`fit_size`] set it (the caps start with the height at most).
pub(crate) fn encoded_size(size: &gst::Element) -> Option<(u32, u32)> {
    let caps = size.property::<gst::Caps>("caps");
    let s = caps.structure(0)?;
    let (w, h) = (s.get::<i32>("width").ok()?, s.get::<i32>("height").ok()?);
    Some((u32::try_from(w).ok()?, u32::try_from(h).ok()?))
}

/// Fixes the encoded size from the first frame's: the capsfilter `size`
/// after the converter gets the size [`output_size`] computes, before the
/// converter negotiates. Later, when a captured window is resized, its
/// frames are scaled (with borders) to the same size rather than changing
/// the encoder's size with every step of the resize. `input` is the
/// converter's sink.
pub(crate) fn lock_size(input: &gst::Pad, size: gst::Element, target_height: Option<u32>) {
    let size = size.downgrade();
    input.add_probe(gst::PadProbeType::EVENT_DOWNSTREAM, move |_, info| {
        let Some(gst::PadProbeData::Event(ev)) = &info.data else {
            return gst::PadProbeReturn::Ok;
        };
        let gst::EventView::Caps(c) = ev.view() else {
            return gst::PadProbeReturn::Ok;
        };
        let Some(size) = size.upgrade() else {
            return gst::PadProbeReturn::Remove;
        };
        // A frame without a usable size cannot fix it; wait for the next.
        if fit_size(&size, c.caps(), target_height) {
            gst::PadProbeReturn::Remove
        } else {
            gst::PadProbeReturn::Ok
        }
    });
}

/// Logs the keyframe requests that reach the encoder: a viewer joined or
/// lost packets and MediaMTX asked the sender for a keyframe.
fn log_keyframe_requests(enc: &gst::Element) {
    let Some(pad) = enc.static_pad("src") else {
        return;
    };
    pad.add_probe(gst::PadProbeType::EVENT_UPSTREAM, |_, info| {
        if let Some(gst::PadProbeData::Event(ev)) = &info.data
            && gst_video::UpstreamForceKeyUnitEvent::parse(ev).is_ok()
        {
            tracing::debug!("keyframe requested");
        }
        gst::PadProbeReturn::Ok
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_sizes_are_even_and_never_upscaled() {
        // 2560x1600 at a 1.5 scale.
        assert_eq!(output_size(1707, 1067, None), (1706, 1066));
        assert_eq!(output_size(1707, 1067, Some(720)), (1152, 720));
        assert_eq!(output_size(1707, 1067, Some(1080)), (1706, 1066));
        assert_eq!(output_size(1707, 1067, Some(1067)), (1706, 1066));
        assert_eq!(output_size(2560, 1600, Some(1080)), (1728, 1080));
        assert_eq!(output_size(1920, 1080, Some(1080)), (1920, 1080));
        // An odd target height (cupstream-cli --height).
        assert_eq!(output_size(1920, 1080, Some(719)), (1278, 718));
        assert_eq!(output_size(1, 1, None), (2, 2));
    }

    #[test]
    fn encoded_size_is_known_once_fitted() {
        crate::init().unwrap();
        let cand = Candidate::by_factory("x264enc").unwrap();
        for (height, want) in [(None, (1706, 1066)), (Some(720), (1152, 720))] {
            let upload =
                gst::parse::bin_from_description(&cand.upload_description(height), true).unwrap();
            let size = upload.by_name("size").unwrap();
            assert_eq!(encoded_size(&size), None, "{height:?}");
            let caps: gst::Caps = "video/x-raw,width=1707,height=1067".parse().unwrap();
            assert!(fit_size(&size, &caps, height));
            assert_eq!(encoded_size(&size), Some(want), "{height:?}");
        }
    }

    /// A source of the given size through the capture tail, the copy
    /// (when the encoder has one), the tee, the converter and the encoder,
    /// as the publisher links them, encoded at each height in turn, changed
    /// while encoding as `set_video` does: the encoded sizes, or the error.
    fn encode(
        cand: &'static Candidate,
        (src_width, src_height): (u32, u32),
        heights: &[Option<u32>],
    ) -> anyhow::Result<Vec<(i32, i32)>> {
        crate::init()?;
        let pipeline = gst::Pipeline::new();
        let src = gst::parse::bin_from_description(
            &format!(
                "appsrc name=src is-live=true format=time \
                 caps=video/x-raw,format=BGRx,width={src_width},height={src_height},framerate=30/1 ! {}",
                crate::capture::capture_tail()
            ),
            true,
        )?;
        let copy = cand.copy_description().map(copy_bin).transpose()?;
        let tee = gst::ElementFactory::make("tee")
            .property("allow-not-linked", true)
            .build()?;
        let queue = gst::ElementFactory::make("queue").build()?;
        let upload = gst::parse::bin_from_description(&cand.upload_description(heights[0]), true)?;
        let enc = cand.make(&encoder::Settings {
            bitrate_kbps: 2000,
            fps: 30,
            keyframe_secs: 1,
        })?;
        let caps = gst::ElementFactory::make("capsfilter")
            .property("caps", cand.output_caps(Profile::Best))
            .build()?;
        let parse = gst::ElementFactory::make("h264parse").build()?;
        let sink = gst::ElementFactory::make("appsink").build()?;
        let chain = [
            tee.clone(),
            queue,
            upload.clone().upcast(),
            enc,
            caps,
            parse,
            sink.clone(),
        ];
        pipeline.add(&src)?;
        pipeline.add_many(&chain)?;
        match &copy {
            Some(c) => {
                pipeline.add(c)?;
                gst::Element::link_many([src.upcast_ref(), c.upcast_ref(), &tee])?;
            }
            None => src.link(&tee)?,
        }
        gst::Element::link_many(&chain)?;
        let input = upload.static_pad("sink").unwrap();
        let size = upload.by_name("size").unwrap();
        lock_size(&input, size.clone(), heights[0]);

        let appsrc = src
            .by_name("src")
            .unwrap()
            .downcast::<gst_app::AppSrc>()
            .unwrap();
        let appsink = sink.downcast::<gst_app::AppSink>().unwrap();
        let bus = pipeline.bus().unwrap();
        pipeline.set_state(gst::State::Playing)?;
        let mut pts = 0u64;
        let mut sizes: Vec<(i32, i32)> = vec![];
        let result = (|| {
            for (n, height) in heights.iter().enumerate() {
                if n > 0 {
                    let caps = input.current_caps().unwrap();
                    fit_size(&size, &caps, *height);
                }
                // Frames until one comes out at a new size.
                let mut got = None;
                for _ in 0..30 {
                    let mut buf = gst::Buffer::with_size((src_width * src_height * 4) as usize)?;
                    buf.get_mut()
                        .unwrap()
                        .set_pts(gst::ClockTime::from_mseconds(pts * 33));
                    pts += 1;
                    let _ = appsrc.push_buffer(buf);
                    if let Some(msg) = bus.pop_filtered(&[gst::MessageType::Error])
                        && let gst::MessageView::Error(e) = msg.view()
                    {
                        anyhow::bail!("{}", e.error());
                    }
                    let Some(sample) = appsink.try_pull_sample(gst::ClockTime::from_mseconds(500))
                    else {
                        continue;
                    };
                    let caps = sample.caps().unwrap();
                    let st = caps.structure(0).unwrap();
                    let dims = (st.get("width")?, st.get("height")?);
                    if sizes.last() != Some(&dims) {
                        got = Some(dims);
                        break;
                    }
                }
                match got {
                    Some(dims) => sizes.push(dims),
                    None if n == 0 => anyhow::bail!("no frame"),
                    None => anyhow::bail!("still {:?} after changing to {height:?}", sizes.last()),
                }
            }
            Ok(())
        })();
        let _ = pipeline.set_state(gst::State::Null);
        result.map(|()| sizes)
    }

    /// Colour bars (still: "smpte" has a square of noise), as the test
    /// source and the capture deliver them.
    const BARS: &str = "videotestsrc is-live=true pattern=smpte75 ! capsfilter caps=video/x-raw,format=BGRx,width=640,height=360,framerate=30/1";

    /// A decoder for the codec's output, if one is installed.
    fn decoder(codec: Codec) -> Option<&'static str> {
        let names: &[&str] = match codec {
            Codec::H264 => &["avdec_h264", "openh264dec"],
            Codec::Av1 => &["dav1ddec", "av1dec", "avdec_av1"],
        };
        names
            .iter()
            .copied()
            .find(|n| gst::ElementFactory::find(n).is_some())
    }

    /// A BGRx frame's size and its B, G and R bytes, row by row.
    fn rgb(sample: &gst::Sample) -> anyhow::Result<((u32, u32), Vec<u8>)> {
        use gst_video::prelude::*;
        let info = gst_video::VideoInfo::from_caps(sample.caps().context("caps")?)?;
        let buffer = sample.buffer().context("buffer")?;
        let frame = gst_video::VideoFrameRef::from_buffer_ref_readable(buffer, &info)
            .map_err(|_| anyhow!("unreadable frame"))?;
        let (w, h) = (frame.width(), frame.height());
        let stride = frame.plane_stride()[0] as usize;
        let data = frame.plane_data(0)?;
        let mut out = Vec::with_capacity((w * h * 3) as usize);
        for y in 0..h as usize {
            for px in data[y * stride..][..w as usize * 4].chunks(4) {
                out.extend_from_slice(&px[..3]);
            }
        }
        Ok(((w, h), out))
    }

    /// How close the 16th frame encoded with `cand`, decoded, is to the
    /// bars it was made from: the PSNR of its RGB in dB. With
    /// `via_capture`, frames take the publisher's way: the capture's copy,
    /// the frame clock, the copy, the tee and a queue. Without, they go
    /// straight from the source into the converter, as in the probe.
    fn psnr(cand: &'static Candidate, via_capture: bool) -> anyhow::Result<f64> {
        crate::init()?;
        let reference = {
            let src = gst::parse::bin_from_description(BARS, true)?;
            let sink = gst_app::AppSink::builder().build();
            let p = gst::Pipeline::new();
            p.add_many([src.upcast_ref(), sink.upcast_ref::<gst::Element>()])?;
            src.link(&sink)?;
            p.set_state(gst::State::Playing)?;
            let sample = sink.try_pull_sample(gst::ClockTime::from_seconds(5));
            let _ = p.set_state(gst::State::Null);
            sample.context("no reference frame")?
        };

        let pipeline = gst::Pipeline::new();
        let capture = gst::parse::bin_from_description(
            &format!("{BARS} ! {}", crate::capture::capture_tail()),
            true,
        )?;
        let frames = if via_capture && cfg!(not(windows)) {
            #[cfg(target_os = "linux")]
            let contexts = if cand.shares_gl() {
                crate::gl::shared_contexts()?
            } else {
                vec![]
            };
            #[cfg(not(target_os = "linux"))]
            let contexts = vec![];
            for c in &contexts {
                pipeline.set_context(c);
            }
            Some(FrameClock::new(
                &capture,
                cand.capture_copy_description(),
                cand.capture_caps(),
                contexts,
                30,
                pipeline.bus().unwrap(),
            )?)
        } else {
            None
        };
        let video_in: gst::Element = match &frames {
            Some(f) => f.source.clone().upcast(),
            None => capture.upcast(),
        };
        // The publisher's copy, tee and queue; the probe has none of them.
        let mut chain = vec![video_in];
        if via_capture {
            if let Some(copy) = cand.copy_description().map(copy_bin).transpose()? {
                chain.push(copy.upcast());
            }
            chain.push(
                gst::ElementFactory::make("tee")
                    .property("allow-not-linked", true)
                    .build()?,
            );
            chain.push(gst::ElementFactory::make("queue").build()?);
        }
        let upload = gst::parse::bin_from_description(&cand.upload_description(None), true)?;
        lock_size(
            &upload.static_pad("sink").unwrap(),
            upload.by_name("size").unwrap(),
            None,
        );
        let enc = cand.make(&encoder::Settings {
            bitrate_kbps: 4000,
            fps: 30,
            keyframe_secs: 1,
        })?;
        let caps = gst::ElementFactory::make("capsfilter")
            .property("caps", cand.output_caps(Profile::Best))
            .build()?;
        let decode = gst::parse::bin_from_description(
            &format!(
                "{} ! {} ! videoconvert ! capsfilter caps=video/x-raw,format=BGRx",
                match cand.codec {
                    Codec::H264 => "h264parse",
                    Codec::Av1 => "av1parse",
                },
                decoder(cand.codec).context("no decoder")?
            ),
            true,
        )?;
        let sink = gst_app::AppSink::builder().sync(false).build();
        chain.extend([
            upload.upcast(),
            enc,
            caps,
            decode.upcast(),
            sink.clone().upcast(),
        ]);
        pipeline.add_many(&chain)?;
        gst::Element::link_many(&chain)?;

        pipeline.set_state(gst::State::Playing)?;
        if let Some(f) = &frames {
            f.start(&pipeline)?;
        }
        let bus = pipeline.bus().unwrap();
        let decoded = (|| {
            for _ in 0..15 {
                if let Some(msg) = bus.pop_filtered(&[gst::MessageType::Error])
                    && let gst::MessageView::Error(e) = msg.view()
                {
                    anyhow::bail!("{}", e.error());
                }
                sink.try_pull_sample(gst::ClockTime::from_seconds(5))
                    .context("no decoded frame")?;
            }
            sink.try_pull_sample(gst::ClockTime::from_seconds(5))
                .context("no decoded frame")
        })();
        if let Some(f) = &frames {
            f.stop();
        }
        let _ = pipeline.set_state(gst::State::Null);
        let decoded = decoded?;

        let (a, b) = (rgb(&reference)?, rgb(&decoded)?);
        anyhow::ensure!(a.0 == b.0, "decoded {:?}, not {:?}", b.0, a.0);
        let sum: f64 =
            a.1.iter()
                .zip(&b.1)
                .map(|(&x, &y)| (f64::from(x) - f64::from(y)).powi(2))
                .sum();
        let mse = sum / a.1.len() as f64;
        Ok(10.0 * (255.0 * 255.0 / mse.max(1e-9)).log10())
    }

    /// Each encoder that works here gets the picture across: not black,
    /// close to the source. Through the capture's copy, as the publisher
    /// runs it, and straight into the converter, as the probe does. The
    /// GL path once encoded black when the source wrote into buffers
    /// glupload offered it (see `Candidate::capture_copy_description`).
    #[test]
    fn encoders_keep_the_picture() {
        crate::init().unwrap();
        let mut tried = 0;
        for cand in encoder::CANDIDATES {
            if decoder(cand.codec).is_none() || cand.probe().is_err() {
                continue;
            }
            tried += 1;
            for via_capture in [true, false] {
                let db = psnr(cand, via_capture).unwrap_or_else(|e| {
                    panic!("{} (via the capture: {via_capture}): {e:#}", cand.factory)
                });
                assert!(
                    db > 25.0,
                    "{} (via the capture: {via_capture}): {db:.1} dB",
                    cand.factory
                );
            }
        }
        assert!(tried > 0, "no encoder to test with");
    }

    /// A capture of noise at 165 Hz as KWin announces it (framerate and
    /// max-framerate 20624/125), through the frame clock and the chain the
    /// publisher links (the copy when the encoder has one, the tee, the
    /// queue, the converter, the encoder) at 60 fps, then at 30 as
    /// `set_video` changes it while encoding. For each frame rate: the
    /// encoder's input caps and the bitrate that comes out, in kbit/s.
    fn encode_noise(cand: &'static Candidate, kbps: u32) -> anyhow::Result<Vec<(gst::Caps, u32)>> {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::time::{Duration, Instant};
        crate::init()?;
        let capture_bin = gst::parse::bin_from_description(
            "videotestsrc is-live=true pattern=snow ! capsfilter caps=video/x-raw,format=BGRx,width=640,height=360,framerate=20624/125,max-framerate=20624/125",
            true,
        )?;
        let pipeline = gst::Pipeline::new();
        #[cfg(target_os = "linux")]
        let contexts = if cand.shares_gl() {
            crate::gl::shared_contexts()?
        } else {
            vec![]
        };
        #[cfg(not(target_os = "linux"))]
        let contexts = vec![];
        for c in &contexts {
            pipeline.set_context(c);
        }
        let frames = FrameClock::new(
            &capture_bin,
            cand.capture_copy_description(),
            cand.capture_caps(),
            contexts,
            60,
            pipeline.bus().unwrap(),
        )?;
        let copy = cand.copy_description().map(copy_bin).transpose()?;
        let tee = gst::ElementFactory::make("tee")
            .property("allow-not-linked", true)
            .build()?;
        let queue = gst::ElementFactory::make("queue")
            .property_from_str("leaky", "downstream")
            .property("max-size-buffers", 2u32)
            .property("max-size-time", 0u64)
            .property("max-size-bytes", 0u32)
            .build()?;
        let upload = gst::parse::bin_from_description(&cand.upload_description(None), true)?;
        let enc = cand.make(&encoder::Settings {
            bitrate_kbps: kbps,
            fps: 60,
            keyframe_secs: 4,
        })?;
        let sink = gst::ElementFactory::make("fakesink")
            .property("sync", false)
            .build()?;
        let source: gst::Element = frames.source.clone().upcast();
        let chain = [
            tee.clone(),
            queue,
            upload.clone().upcast(),
            enc.clone(),
            sink,
        ];
        pipeline.add(&source)?;
        pipeline.add_many(&chain)?;
        match &copy {
            Some(c) => {
                pipeline.add(c)?;
                gst::Element::link_many([&source, c.upcast_ref(), &tee])?;
            }
            None => source.link(&tee)?,
        }
        gst::Element::link_many(&chain)?;
        lock_size(
            &upload.static_pad("sink").unwrap(),
            upload.by_name("size").unwrap(),
            None,
        );
        let bytes = Arc::new(AtomicU64::new(0));
        let b = bytes.clone();
        enc.static_pad("src")
            .unwrap()
            .add_probe(gst::PadProbeType::BUFFER, move |_, info| {
                if let Some(buf) = info.buffer() {
                    b.fetch_add(buf.size() as u64, Ordering::Relaxed);
                }
                gst::PadProbeReturn::Ok
            });

        pipeline.set_state(gst::State::Playing)?;
        let result = (|| {
            frames.start(&pipeline)?;
            let mut out = vec![];
            for fps in [60, 30] {
                frames.set_fps(fps);
                // Past the first keyframe, and the encoder's start again.
                std::thread::sleep(Duration::from_millis(500));
                let (before, since) = (bytes.load(Ordering::Relaxed), Instant::now());
                std::thread::sleep(Duration::from_millis(1500));
                let bits = (bytes.load(Ordering::Relaxed) - before) * 8;
                if let Some(msg) = pipeline
                    .bus()
                    .unwrap()
                    .pop_filtered(&[gst::MessageType::Error])
                    && let gst::MessageView::Error(e) = msg.view()
                {
                    anyhow::bail!("{}", e.error());
                }
                let caps = enc
                    .static_pad("sink")
                    .and_then(|p| p.current_caps())
                    .ok_or_else(|| anyhow::anyhow!("no caps"))?;
                out.push((caps, (bits / since.elapsed().as_millis() as u64) as u32));
            }
            Ok(out)
        })();
        frames.stop();
        let _ = pipeline.set_state(gst::State::Null);
        result
    }

    /// Encoders budget the bits of each frame from the frame rate in their
    /// caps: those must say the stream's, not the capture's, and follow it
    /// when it changes while live, or a 165 Hz screen gets about 60/165 of
    /// the bitrate. x264 and NVENC then deliver close to their bitrate
    /// (x264 about 97% at 60 fps and 80% at 30 here, NVENC 113% at both,
    /// against 36% and 18% for x264 with the capture's caps). OpenH264
    /// drops most frames of noise whatever its caps say.
    #[test]
    fn encoders_get_the_stream_frame_rate() {
        crate::init().unwrap();
        let mut tried = 0;
        for name in ["x264enc", "openh264enc", "vah264enc", "nvh264enc"] {
            let Some(cand) = Candidate::by_factory(name).filter(|c| c.probe().is_ok()) else {
                continue;
            };
            tried += 1;
            let got = encode_noise(cand, 2000).unwrap_or_else(|e| panic!("{name}: {e:#}"));
            for ((caps, kbps), fps) in got.iter().zip([60, 30]) {
                let s = caps.structure(0).unwrap();
                assert_eq!(
                    s.get::<gst::Fraction>("framerate").ok(),
                    Some(gst::Fraction::new(fps, 1)),
                    "{name}: {caps}"
                );
                assert!(!s.has_field("max-framerate"), "{name}: {caps}");
                if ["x264enc", "nvh264enc"].contains(&name) {
                    assert!(
                        (1200..=2600).contains(kbps),
                        "{name} at {fps} fps: {kbps} kbit/s"
                    );
                }
            }
        }
        assert!(tried > 0, "no H.264 encoder to test with");
    }

    /// Audio published to a local WHIP server, which then goes away: once
    /// the server received it, the sink reports the session lost (RTCP
    /// stops, or the connection fails) as an error `session_lost`
    /// recognises. whipclientsink alone carried on silently.
    #[test]
    fn lost_sessions_are_reported() {
        crate::init().unwrap();
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let server = gst::Pipeline::new();
        let src = gst::ElementFactory::make("whipserversrc")
            .property("stun-server", None::<String>)
            .build()
            .unwrap();
        src.property::<glib::Object>("signaller")
            .set_property("host-addr", format!("http://127.0.0.1:{port}"));
        let s = server.downgrade();
        src.connect_pad_added(move |_, pad| {
            let Some(server) = s.upgrade() else { return };
            let sink = gst::ElementFactory::make("fakesink").build().unwrap();
            server.add(&sink).unwrap();
            sink.sync_state_with_parent().unwrap();
            let _ = pad.link(&sink.static_pad("sink").unwrap());
        });
        server.add(&src).unwrap();
        server.set_state(gst::State::Playing).unwrap();

        let client = gst::parse::launch(
            "audiotestsrc is-live=true ! opusenc ! whipclientsink name=whip congestion-control=disabled",
        )
        .unwrap()
        .downcast::<gst::Pipeline>()
        .unwrap();
        let sink = client.by_name("whip").unwrap();
        sink.set_property("stun-server", None::<String>);
        sink.property::<glib::Object>("signaller").set_property(
            "whip-endpoint",
            format!("http://127.0.0.1:{port}/whip/endpoint"),
        );
        let session = watch_session(&sink);
        let bus = client.bus().unwrap();
        client.set_state(gst::State::Playing).unwrap();

        let result = (|| {
            let error = || {
                bus.pop_filtered(&[gst::MessageType::Error])
                    .map(|msg| (session_lost(&msg), format!("{msg:?}")))
            };
            let start = Instant::now();
            while !session.connected.load(Ordering::SeqCst) {
                if let Some((_, e)) = error() {
                    anyhow::bail!("before connecting: {e}");
                }
                anyhow::ensure!(start.elapsed() < Duration::from_secs(20), "never connected");
                std::thread::sleep(Duration::from_millis(100));
            }
            server.set_state(gst::State::Null)?;
            let gone = Instant::now();
            loop {
                match error() {
                    Some((true, _)) => return Ok(gone.elapsed()),
                    Some((false, e)) => anyhow::bail!("not a lost session: {e}"),
                    None => {}
                }
                anyhow::ensure!(gone.elapsed() < Duration::from_secs(40), "nothing reported");
                std::thread::sleep(Duration::from_millis(100));
            }
        })();
        let _ = client.set_state(gst::State::Null);
        let _ = server.set_state(gst::State::Null);
        let after = result.unwrap();
        eprintln!("reported {after:?} after the server went away");
    }

    #[test]
    fn odd_source_sizes_encode() {
        crate::init().unwrap();
        let mut tried = 0;
        for name in ["x264enc", "openh264enc", "vah264enc", "nvh264enc"] {
            let Some(cand) = Candidate::by_factory(name).filter(|c| c.probe().is_ok()) else {
                continue;
            };
            tried += 1;
            for (height, want) in [
                (None, (1706, 1066)),
                (Some(720), (1152, 720)),
                (Some(1080), (1706, 1066)),
            ] {
                let got = encode(cand, (1707, 1067), &[height])
                    .unwrap_or_else(|e| panic!("{name} at {height:?}: {e:#}"));
                assert_eq!(got, [want], "{name} at {height:?}");
            }
        }
        assert!(tried > 0, "no H.264 encoder to test with");
    }

    /// Changing the quality while live: the converter scales to the new
    /// size and the encoder follows. Twice: from the source's own size,
    /// where a scaler may start out passing frames through, down and back
    /// up; and from a scaled-down start up to a larger size, which only
    /// works if the copy before the tee kept the source's size.
    #[test]
    fn size_changes_while_encoding() {
        crate::init().unwrap();
        let mut tried = 0;
        for name in ["x264enc", "openh264enc", "vah264enc", "nvh264enc"] {
            let Some(cand) = Candidate::by_factory(name).filter(|c| c.probe().is_ok()) else {
                continue;
            };
            tried += 1;
            let got = encode(cand, (1920, 1080), &[None, Some(720), None])
                .unwrap_or_else(|e| panic!("{name} from the source's size: {e:#}"));
            assert_eq!(got, [(1920, 1080), (1280, 720), (1920, 1080)], "{name}");
            let got = encode(cand, (2560, 1600), &[Some(720), Some(1440)])
                .unwrap_or_else(|e| panic!("{name} from 720p: {e:#}"));
            assert_eq!(got, [(1152, 720), (2304, 1440)], "{name}");
        }
        assert!(tried > 0, "no H.264 encoder to test with");
    }
}
