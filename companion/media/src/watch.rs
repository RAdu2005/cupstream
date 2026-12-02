//! Watching a stream over WHEP and counting decoded frames: the check that
//! what the app publishes actually plays (cupstream-cli watch, and pipeline
//! tests).

use anyhow::{anyhow, bail};
use gst::glib;
use gst::prelude::*;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// What a viewer received.
#[derive(Debug, Default)]
pub struct WatchReport {
    pub video_frames: u64,
    pub audio_buffers: u64,
    /// From connecting to the first decoded video frame.
    pub first_frame: Option<Duration>,
    /// The sizes of the decoded frames, in the order they changed.
    pub sizes: Vec<(i32, i32)>,
    /// The longest time between two decoded video frames after the first.
    pub longest_gap: Duration,
}

/// Plays a WHEP endpoint for `duration` and reports what was decoded. With
/// `record`, it also writes what a viewer receives into that directory, for
/// quality checks: the audio as raw PCM (`audio.s16le`: 48 kHz, stereo,
/// signed 16-bit) and one video frame per second (`frame-NNN.png`).
pub fn watch(
    url: &str,
    token: Option<&str>,
    duration: Duration,
    record: Option<&Path>,
) -> anyhow::Result<WatchReport> {
    let record = record.map(Path::to_path_buf);
    let pipeline = gst::Pipeline::new();
    let src = gst::ElementFactory::make("whepclientsrc").build()?;
    let signaller = src.property::<glib::Object>("signaller");
    signaller.set_property("whep-endpoint", url);
    if let Some(t) = token {
        signaller.set_property("auth-token", t);
    }
    src.set_property("stun-server", None::<String>);
    // For a stream without audio, MediaMTX answers with a silent PCMU track
    // (browsers need one to show video) and refuses an offer whose audio
    // section has no codec for it. whepclientsrc only offers Opus, so add
    // PCMU to its audio transceiver.
    signaller.connect("webrtcbin-ready", false, |args| {
        let webrtcbin = args[2].get::<gst::Element>().expect("webrtcbin");
        crate::webrtcbin_without_upnp(&webrtcbin);
        webrtcbin.connect("on-new-transceiver", false, |args| {
            let transceiver = args[1]
                .get::<gst_webrtc::WebRTCRTPTransceiver>()
                .expect("transceiver");
            if transceiver.property::<gst_webrtc::WebRTCKind>("kind")
                == gst_webrtc::WebRTCKind::Audio
                && let Some(mut caps) =
                    transceiver.property::<Option<gst::Caps>>("codec-preferences")
            {
                caps.make_mut().append_structure(
                    gst::Structure::builder("application/x-rtp")
                        .field("media", "audio")
                        .field("encoding-name", "PCMU")
                        .field("clock-rate", 8000)
                        .field("payload", 0)
                        .build(),
                );
                transceiver.set_property("codec-preferences", caps);
            }
            None
        });
        None
    });
    pipeline.add(&src)?;

    let video = Arc::new(AtomicU64::new(0));
    let audio = Arc::new(AtomicU64::new(0));
    let first: Arc<Mutex<Option<Duration>>> = Arc::default();
    let size: Arc<Mutex<Vec<(i32, i32)>>> = Arc::default();
    let gaps: Arc<Mutex<(Option<Instant>, Duration)>> = Arc::default();
    let started = Instant::now();

    let weak = pipeline.downgrade();
    let (v, a, f, sz, g) = (
        video.clone(),
        audio.clone(),
        first.clone(),
        size.clone(),
        gaps.clone(),
    );
    src.connect_pad_added(move |_, pad| {
        let Some(pipeline) = weak.upgrade() else {
            return;
        };
        let is_video = pad.name().starts_with("video");
        // whepclientsrc may hand out encoded media; decode it either way.
        let decode = gst::ElementFactory::make("decodebin")
            .build()
            .expect("decodebin");
        pipeline.add(&decode).expect("add decodebin");
        decode.sync_state_with_parent().ok();
        pad.link(&decode.static_pad("sink").expect("sink pad")).ok();
        let (v, a, f, sz, g) = (v.clone(), a.clone(), f.clone(), sz.clone(), g.clone());
        let weak = pipeline.downgrade();
        let record = record.clone();
        decode.connect_pad_added(move |_, pad| {
            let Some(pipeline) = weak.upgrade() else {
                return;
            };
            let sink: gst::Element = match &record {
                Some(dir) => {
                    let desc = if is_video {
                        format!(
                            "queue leaky=downstream max-size-buffers=2 ! videoconvert ! videorate drop-only=true max-rate=1 ! pngenc ! multifilesink location=\"{}\"",
                            dir.join("frame-%03d.png").display()
                        )
                    } else {
                        format!(
                            "audioconvert ! audioresample ! capsfilter caps=audio/x-raw,format=S16LE,rate=48000,channels=2 ! filesink location=\"{}\"",
                            dir.join("audio.s16le").display()
                        )
                    };
                    gst::parse::bin_from_description(&desc, true).expect("recording bin").upcast()
                }
                None => gst::ElementFactory::make("fakesink").property("sync", false).build().expect("fakesink"),
            };
            pipeline.add(&sink).expect("add fakesink");
            sink.sync_state_with_parent().ok();
            pad.link(&sink.static_pad("sink").expect("sink pad")).ok();
            let (v, a, f, sz, g) = (v.clone(), a.clone(), f.clone(), sz.clone(), g.clone());
            pad.add_probe(gst::PadProbeType::BUFFER, move |pad, _| {
                if is_video {
                    let now = Instant::now();
                    let mut g = g.lock().unwrap();
                    if let Some(last) = g.0 {
                        g.1 = g.1.max(now - last);
                    }
                    g.0 = Some(now);
                    if v.fetch_add(1, Ordering::Relaxed) == 0 {
                        *f.lock().unwrap() = Some(started.elapsed());
                    }
                    if let Some(info) = pad
                        .current_caps()
                        .and_then(|c| gst_video::VideoInfo::from_caps(&c).ok())
                    {
                        let size = (info.width() as i32, info.height() as i32);
                        let mut sizes = sz.lock().unwrap();
                        if sizes.last() != Some(&size) {
                            sizes.push(size);
                        }
                    }
                } else {
                    a.fetch_add(1, Ordering::Relaxed);
                }
                gst::PadProbeReturn::Ok
            });
        });
    });

    pipeline.set_state(gst::State::Playing)?;
    let bus = pipeline.bus().expect("pipelines have a bus");
    let deadline = Instant::now() + duration;
    let result = loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break Ok(());
        }
        let Some(msg) = bus.timed_pop_filtered(
            gst::ClockTime::from_mseconds(left.as_millis().min(200) as u64),
            &[gst::MessageType::Error, gst::MessageType::Eos],
        ) else {
            continue;
        };
        match msg.view() {
            gst::MessageView::Error(e) => break Err(anyhow!("{}", e.error())),
            _ => break Ok(()),
        }
    };
    let _ = pipeline.set_state(gst::State::Null);
    result?;
    let report = WatchReport {
        video_frames: video.load(Ordering::Relaxed),
        audio_buffers: audio.load(Ordering::Relaxed),
        first_frame: *first.lock().unwrap(),
        sizes: std::mem::take(&mut *size.lock().unwrap()),
        longest_gap: gaps.lock().unwrap().1,
    };
    if report.video_frames == 0 {
        bail!("no video frame was decoded ({report:?})");
    }
    Ok(report)
}
