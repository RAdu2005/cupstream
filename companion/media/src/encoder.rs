//! Video encoders: the candidates for each platform in order of preference,
//! a probe that checks a candidate really works on this machine (an element
//! can exist while its driver or GPU cannot encode), and the settings that
//! make each one suitable for live streaming (no B-frames, low latency,
//! a bitrate that can change while live).

use anyhow::{Context, anyhow, bail};
use gst::glib;
use gst::prelude::*;
use std::time::Duration;

/// Video codecs viewers can decode without transcoding (overview 3.1):
/// H.264 by default, AV1 optional.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Codec {
    H264,
    Av1,
}

/// The H.264 profile to encode in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Profile {
    /// High where the encoder offers it, else Main or Constrained
    /// Baseline: High's CABAC and 8x8 transforms give a better picture at
    /// the same bitrate. The stream itself.
    Best,
    /// Constrained Baseline, the profile every WebRTC endpoint must
    /// decode: the low-quality version.
    Compatible,
}

/// How frames reach an encoder: the converter that uploads and converts
/// them, so hardware encoders get GPU memory without a copy through the CPU.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Upload {
    /// videoconvertscale into system memory (software encoders).
    System,
    /// vapostproc into VA memory (VA-API).
    Va,
    /// OpenGL conversion (NVENC on Linux): the capture copies each frame
    /// into a GL texture, which the encoder takes directly. Not cudaupload
    /// and cudaconvertscale: GStreamer has cudaconvertscale only where the
    /// CUDA toolkit's runtime compiler (libnvrtc) is installed, which the
    /// driver alone does not provide.
    Gl,
    /// d3d11upload and d3d11convert (Windows hardware encoders).
    D3d11,
}

/// One encoder element.
#[derive(Clone, Copy, Debug)]
pub struct Candidate {
    pub factory: &'static str,
    pub label: &'static str,
    pub codec: Codec,
    pub hardware: bool,
    pub upload: Upload,
}

const fn c(
    factory: &'static str,
    label: &'static str,
    codec: Codec,
    hardware: bool,
    upload: Upload,
) -> Candidate {
    Candidate {
        factory,
        label,
        codec,
        hardware,
        upload,
    }
}

/// Encoders in order of preference. Only those whose element exists are
/// probed; the first that works is used. AV1 is hardware only: software AV1
/// is too slow for live streaming, and svtav1enc stalls in its low-delay
/// mode (GStreamer 1.28, SVT-AV1 4.2).
#[cfg(target_os = "linux")]
pub const CANDIDATES: &[Candidate] = &[
    c("nvh264enc", "NVENC", Codec::H264, true, Upload::Gl),
    c("vah264enc", "VA-API", Codec::H264, true, Upload::Va),
    c(
        "vah264lpenc",
        "VA-API (low power)",
        Codec::H264,
        true,
        Upload::Va,
    ),
    c("x264enc", "x264", Codec::H264, false, Upload::System),
    c(
        "openh264enc",
        "OpenH264",
        Codec::H264,
        false,
        Upload::System,
    ),
    c("nvav1enc", "NVENC", Codec::Av1, true, Upload::Gl),
    c("vaav1enc", "VA-API", Codec::Av1, true, Upload::Va),
    c(
        "vaav1lpenc",
        "VA-API (low power)",
        Codec::Av1,
        true,
        Upload::Va,
    ),
];

// NVENC only through nvd3d11h264enc and nvd3d11av1enc. The nvcodec plugin
// also registers nvh264enc and nvav1enc, the same encoder taking CUDA
// memory, which cannot link after d3d11convert: listed too, they showed as a
// second NVENC that is never available.
#[cfg(windows)]
pub const CANDIDATES: &[Candidate] = &[
    c("nvd3d11h264enc", "NVENC", Codec::H264, true, Upload::D3d11),
    c("amfh264enc", "AMD AMF", Codec::H264, true, Upload::D3d11),
    c(
        "qsvh264enc",
        "Intel Quick Sync",
        Codec::H264,
        true,
        Upload::D3d11,
    ),
    c(
        "mfh264enc",
        "Media Foundation",
        Codec::H264,
        true,
        Upload::D3d11,
    ),
    c("x264enc", "x264", Codec::H264, false, Upload::System),
    c(
        "openh264enc",
        "OpenH264",
        Codec::H264,
        false,
        Upload::System,
    ),
    c("nvd3d11av1enc", "NVENC", Codec::Av1, true, Upload::D3d11),
    c("amfav1enc", "AMD AMF", Codec::Av1, true, Upload::D3d11),
    c(
        "qsvav1enc",
        "Intel Quick Sync",
        Codec::Av1,
        true,
        Upload::D3d11,
    ),
];

#[cfg(not(any(target_os = "linux", windows)))]
pub const CANDIDATES: &[Candidate] = &[
    c("x264enc", "x264", Codec::H264, false, Upload::System),
    c(
        "openh264enc",
        "OpenH264",
        Codec::H264,
        false,
        Upload::System,
    ),
];

/// Encoder settings.
#[derive(Clone, Copy, Debug)]
pub struct Settings {
    pub bitrate_kbps: u32,
    pub fps: u32,
    /// Seconds between keyframes. Viewers who join or lose packets ask for
    /// one at once (PLI), so this can be long, which saves bits on screen
    /// content.
    pub keyframe_secs: u32,
}

impl Candidate {
    pub fn by_factory(name: &str) -> Option<&'static Candidate> {
        CANDIDATES.iter().find(|c| c.factory == name)
    }

    /// Whether the element is installed.
    pub fn installed(&self) -> bool {
        gst::ElementFactory::find(self.factory).is_some()
    }

    /// The converter in front of the encoder, as a launch description,
    /// scaled to `height` (keeping the aspect ratio) when given. Its
    /// capsfilter "size" sets the size; the element in front of it scales.
    pub fn upload_description(&self, height: Option<u32>) -> String {
        // Square pixels: given only a height, scalers otherwise keep the
        // width and change the pixel aspect ratio, which WebRTC does not
        // carry, so viewers would see the picture squashed.
        let size = match height {
            Some(h) => format!(",height={h},pixel-aspect-ratio=1/1"),
            None => ",pixel-aspect-ratio=1/1".into(),
        };
        match self.upload {
            // A description cannot end with bare caps, hence capsfilter.
            Upload::System => {
                format!(
                    "videoconvertscale ! capsfilter name=size caps=\"video/x-raw,format=I420{size}\""
                )
            }
            Upload::Va => format!(
                "vapostproc add-borders=true ! capsfilter name=size caps=\"video/x-raw(memory:VAMemory),format=NV12{size}\""
            ),
            // The scaler is glshader with its default shader, which draws
            // the frame at the size "size" asks for. Not glcolorscale: at
            // the source's own size it passes frames through and then
            // refuses another size while live (GStreamer 1.28). GL filters
            // take RGBA, hence a conversion on each side. The identity is
            // for frames in system memory (the probe's); see
            // `capture_copy_description`.
            Upload::Gl => format!(
                "identity drop-allocation=true ! glupload ! glcolorconvert ! glshader ! capsfilter name=size caps=\"video/x-raw(memory:GLMemory),format=RGBA{size}\" ! glcolorconvert ! capsfilter caps=\"video/x-raw(memory:GLMemory),format=NV12\""
            ),
            Upload::D3d11 => format!(
                "d3d11upload ! d3d11convert ! capsfilter name=size caps=\"video/x-raw(memory:D3D11Memory),format=NV12{size}\""
            ),
        }
    }

    /// Whether the capture should copy frames out of PipeWire's buffers
    /// itself (see `capture::open`): encoders that take frames in system
    /// memory get them in shared memory.
    pub fn copies_from_capture(&self) -> bool {
        matches!(self.upload, Upload::System)
    }

    /// The GStreamer contexts the capture's pipeline and the publishing
    /// pipeline must share, as frames cross between them on the GPU: a VA
    /// display for VA-API (VA surfaces, see `va`), an OpenGL display and
    /// context for NVENC on Linux (GL textures, see `gl`). None for the
    /// others.
    pub(crate) fn shared_contexts(&self) -> anyhow::Result<Vec<gst::Context>> {
        match self.upload {
            Upload::Va => crate::va::shared_contexts(),
            #[cfg(target_os = "linux")]
            Upload::Gl => crate::gl::shared_contexts(),
            _ => Ok(vec![]),
        }
    }

    /// The memory the capture should deliver frames in for this encoder
    /// (after `capture_copy_description`): VA surfaces for VA-API, GL
    /// textures for NVENC on Linux, system memory for the others. Fixed here
    /// because the capture runs in a pipeline of its own (see `frames`) and
    /// cannot see the encoder.
    pub fn capture_caps(&self) -> gst::Caps {
        match self.upload {
            Upload::Va => "video/x-raw(memory:VAMemory)".parse().expect("valid caps"),
            Upload::D3d11 => "video/x-raw(memory:D3D11Memory); video/x-raw"
                .parse()
                .expect("valid caps"),
            Upload::Gl => "video/x-raw(memory:GLMemory)".parse().expect("valid caps"),
            Upload::System => "video/x-raw".parse().expect("valid caps"),
        }
    }

    /// A copy at the end of the capture, for encoders on the GPU: the
    /// compositor's DMA-BUF frame is copied into a VA surface of our own
    /// and handed back at once, so the frame waiting for the frame clock,
    /// and the one being encoded, are never the compositor's own (KWin has
    /// 4). Both pipelines share the VA display the surface belongs to (see
    /// `shared_contexts`). Not into a DMA-BUF: given KWin's DMA-BUF caps,
    /// vapostproc would pass the frame through rather than copy it, and
    /// GStreamer 1.28 refuses DMA-BUF to an appsink altogether. The copy
    /// converts to the encoders' NV12 at the source's size, the one GPU
    /// pass per frame there was before (a copy in the source's RGB, then
    /// converted, kept the GPU twice as busy); the converters in front of
    /// each encoder scale. The surfaces come from
    /// a pool without an upper limit (vapostproc's own, as the appsink
    /// proposes none), so the frames the frame clock and the publishing
    /// side hold never leave the capture without one. vapostproc also makes
    /// the capture negotiate DMA-BUF, as it did feeding the encoder
    /// directly; other sources (X11, the test source) are uploaded.
    ///
    /// For NVENC, glupload imports the compositor's DMA-BUF frame and
    /// glshader draws it into a texture of its own (glcolorconvert alone
    /// would pass an RGBA frame through, still the compositor's). The
    /// texture stays on the GPU: NVIDIA's are tiled, which GStreamer does
    /// not export as DMA-BUF, so it crosses as GL memory instead (see
    /// `shared_contexts`). Other sources (X11, the test source) are
    /// uploaded.
    ///
    /// The identity keeps a source from writing its frames into buffers
    /// glupload offers it. For frames in system memory, glupload (GStreamer
    /// 1.28, with access to /dev/udmabuf) offers memfd buffers, which it
    /// then imports as DMA-BUF into a GL_TEXTURE_2D texture. NVIDIA's EGL
    /// imports linear RGB DMA-BUFs only as external textures, so the import
    /// fails ("<image> and <target> are incompatible"), glupload does not
    /// notice, and the frames are black. Sources that allocate their own
    /// buffers (videotestsrc then, ximagesrc and pipewiresrc always) have
    /// them copied in instead; DMA-BUF from PipeWire is imported as before.
    pub fn capture_copy_description(&self) -> Option<&'static str> {
        match self.upload {
            Upload::Va => {
                Some("vapostproc ! capsfilter caps=\"video/x-raw(memory:VAMemory),format=NV12\"")
            }
            Upload::Gl => Some(
                "identity drop-allocation=true ! glupload ! glcolorconvert ! glshader ! capsfilter caps=\"video/x-raw(memory:GLMemory),format=RGBA\"",
            ),
            _ => None,
        }
    }

    /// The copy in the publishing pipeline, before the stream and its
    /// low-quality version branch off (VA-API). The capture's copy (see
    /// `capture_copy_description`) already delivers NV12 at the source's
    /// size, which this passes through. It keeps the source's size (see
    /// `publish::copy_bin`): the capsfilter "size" gets it.
    pub fn copy_description(&self) -> Option<&'static str> {
        match self.upload {
            Upload::Va => Some(
                "vapostproc ! capsfilter name=size caps=\"video/x-raw(memory:VAMemory),format=NV12\"",
            ),
            _ => None,
        }
    }

    /// The caps the encoder's output is restricted to: H.264 without
    /// B-frames in `profile`, or AV1. MediaMTX accepts every H.264 profile
    /// here and relays it as it is (docs/low-quality.md#video-codecs).
    pub fn output_caps(&self, profile: Profile) -> gst::Caps {
        let base = "video/x-h264,stream-format=byte-stream,alignment=au";
        match (self.codec, profile) {
            (Codec::Av1, _) => "video/x-av1".parse().expect("valid caps"),
            (Codec::H264, Profile::Compatible) => format!("{base},profile=constrained-baseline")
                .parse()
                .expect("valid caps"),
            // One profile, not a list in order of preference: given a
            // list, NVENC takes Constrained Baseline whatever the order.
            (Codec::H264, Profile::Best) if self.offers_high() => {
                format!("{base},profile=high").parse().expect("valid caps")
            }
            (Codec::H264, Profile::Best) => {
                format!("{base},profile=(string){{ main, constrained-baseline }}")
                    .parse()
                    .expect("valid caps")
            }
        }
    }

    /// Whether the encoder's output template offers the High profile. The
    /// VA-API and NVENC plugins register their templates from what the GPU
    /// and driver support.
    fn offers_high(&self) -> bool {
        let high = gst::Caps::builder("video/x-h264")
            .field("profile", "high")
            .build();
        gst::ElementFactory::find(self.factory).is_some_and(|f| {
            f.static_pad_templates()
                .iter()
                .any(|t| t.direction() == gst::PadDirection::Src && t.caps().can_intersect(&high))
        })
    }

    /// Creates the encoder element, configured for live streaming.
    pub fn make(&self, s: &Settings) -> anyhow::Result<gst::Element> {
        let enc = gst::ElementFactory::make(self.factory)
            .build()
            .with_context(|| format!("creating {}", self.factory))?;
        configure(&enc, s);
        Ok(enc)
    }

    /// Encodes test frames through the same converter, into the stream's
    /// caps, until the first encoded frame comes out, to check the encoder
    /// works on this machine.
    /// A driver that blocks (seen with hardware encoders on machines
    /// without the GPU) is given up on after 15 seconds; its thread is left
    /// behind rather than blocking the caller.
    pub fn probe(&self) -> anyhow::Result<()> {
        if !self.installed() {
            bail!("{} is not installed", self.factory);
        }
        let cand = *self;
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name(format!("probe-{}", self.factory))
            .spawn(move || {
                let _ = tx.send(cand.run_probe());
            })?;
        rx.recv_timeout(Duration::from_secs(15))
            .unwrap_or_else(|_| Err(anyhow!("the encoder did not answer within 15 seconds")))
    }

    fn run_probe(&self) -> anyhow::Result<()> {
        let desc = format!(
            "videotestsrc is-live=true ! video/x-raw,width=640,height=360,framerate=30/1 ! {} ! {} name=enc ! capsfilter caps=\"{}\" ! fakesink name=out",
            self.upload_description(None),
            self.factory,
            self.output_caps(Profile::Best)
        );
        let pipeline = gst::parse::launch(&desc)?
            .downcast::<gst::Pipeline>()
            .map_err(|_| anyhow!("not a pipeline"))?;
        let enc = pipeline.by_name("enc").expect("named in the description");
        configure(
            &enc,
            &Settings {
                bitrate_kbps: 1000,
                fps: 30,
                keyframe_secs: 1,
            },
        );
        let (tx, rx) = std::sync::mpsc::channel();
        let pad = pipeline
            .by_name("out")
            .and_then(|o| o.static_pad("sink"))
            .expect("fakesink has a sink pad");
        pad.add_probe(gst::PadProbeType::BUFFER, move |_, _| {
            let _ = tx.send(());
            gst::PadProbeReturn::Remove
        });

        pipeline.set_state(gst::State::Playing)?;
        let bus = pipeline.bus().expect("pipelines have a bus");
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let result = loop {
            if rx.try_recv().is_ok() {
                break Ok(());
            }
            if let Some(msg) = bus.timed_pop_filtered(
                gst::ClockTime::from_mseconds(50),
                &[gst::MessageType::Error],
            ) && let gst::MessageView::Error(e) = msg.view()
            {
                break Err(anyhow!("{}", e.error()));
            }
            if std::time::Instant::now() > deadline {
                break Err(anyhow!("no output after 10 seconds"));
            }
        };
        let _ = pipeline.set_state(gst::State::Null);
        result
    }
}

/// Picks an encoder: the one named, or the first candidate for the codec
/// that passes the probe. Returns it with the reasons the ones before it
/// were skipped.
pub fn choose(
    codec: Codec,
    name: Option<&str>,
) -> anyhow::Result<(&'static Candidate, Vec<String>)> {
    if let Some(name) = name {
        let cand = Candidate::by_factory(name).ok_or_else(|| anyhow!("unknown encoder {name}"))?;
        cand.probe()
            .with_context(|| format!("{name} does not work on this machine"))?;
        return Ok((cand, vec![]));
    }
    let mut skipped = vec![];
    for cand in CANDIDATES
        .iter()
        .filter(|c| c.codec == codec && c.installed())
    {
        match cand.probe() {
            Ok(()) => return Ok((cand, skipped)),
            Err(e) => skipped.push(format!("{} ({}): {e:#}", cand.label, cand.factory)),
        }
    }
    bail!(
        "no working {codec:?} encoder; tried: {}",
        skipped.join("; ")
    )
}

/// Sets a property from a string if the element has it and accepts the
/// value, so one table of settings works across GStreamer versions and
/// vendors.
fn set(enc: &gst::Element, name: &str, value: &str) {
    let Some(pspec) = enc.find_property(name) else {
        return;
    };
    if !pspec.flags().contains(glib::ParamFlags::WRITABLE) {
        return;
    }
    match glib::Value::deserialize_with_pspec(value, &pspec) {
        Ok(v) => enc.set_property_from_value(name, &v),
        Err(_) => tracing::debug!("{}: {name}={value} is not supported", enc.name()),
    }
}

fn configure(enc: &gst::Element, s: &Settings) {
    let gop = (s.fps * s.keyframe_secs).max(1).to_string();
    let factory = enc
        .factory()
        .map(|f| f.name().to_string())
        .unwrap_or_default();
    match factory.as_str() {
        "x264enc" => {
            set(enc, "tune", "zerolatency");
            set(enc, "speed-preset", "veryfast");
            set(enc, "bframes", "0");
            set(enc, "key-int-max", &gop);
        }
        "openh264enc" => {
            // Without frame skipping OpenH264 does not hold its bitrate on
            // busy content (5 to 50 times it, more on noise); with it, it
            // drops frames instead. Its screen mode then drops far more
            // than its camera mode (8 against 16 to 29 fps at 720p30 and
            // 1.2 Mbit/s), for no sharper text.
            set(enc, "rate-control", "bitrate");
            set(enc, "enable-frame-skip", "true");
            set(enc, "usage-type", "camera");
            set(enc, "complexity", "low");
            set(enc, "gop-size", &gop);
        }
        f if f.starts_with("va") => {
            set(enc, "rate-control", "cbr");
            set(enc, "b-frames", "0");
            set(enc, "key-int-max", &gop);
            set(enc, "ref-frames", "1");
            // 1 is best quality, 7 fastest.
            set(enc, "target-usage", "6");
        }
        f if f.starts_with("nv") => {
            set(enc, "rc-mode", "cbr");
            set(enc, "bframes", "0");
            set(enc, "b-frames", "0");
            set(enc, "gop-size", &gop);
            set(enc, "zerolatency", "true");
            set(enc, "tune", "ultra-low-latency");
            set(enc, "preset", "p4");
        }
        f if f.starts_with("amf") => {
            set(enc, "rate-control", "cbr");
            set(enc, "usage", "ultra-low-latency");
            set(enc, "gop-size", &gop);
            set(enc, "b-frames", "0");
        }
        f if f.starts_with("qsv") => {
            set(enc, "rate-control", "cbr");
            set(enc, "b-frames", "0");
            set(enc, "gop-size", &gop);
            set(enc, "low-latency", "true");
        }
        f if f.starts_with("mf") => {
            set(enc, "rc-mode", "cbr");
            set(enc, "bframes", "0");
            set(enc, "gop-size", &gop);
            set(enc, "low-latency", "true");
        }
        _ => {}
    }
    set_bitrate(enc, s.bitrate_kbps);
}

/// Changes the bitrate, also while live (the server's target bitrate, or
/// the user's setting).
pub fn set_bitrate(enc: &gst::Element, kbps: u32) {
    let factory = enc
        .factory()
        .map(|f| f.name().to_string())
        .unwrap_or_default();
    match factory.as_str() {
        "openh264enc" => set(enc, "bitrate", &(kbps * 1000).to_string()),
        _ => set(enc, "bitrate", &kbps.to_string()),
    }
}

/// What screen content needs to look sharp with H.264, in kbit/s, at a
/// width, height and frame rate. Between these points the bitrate follows
/// a power of the pixel rate (straight lines on a log-log scale): twice
/// the pixels need less than twice the bits.
const AUTO_POINTS: [(u32, u32, u32, u32); 5] = [
    (1280, 720, 30, 3000),
    (1920, 1080, 30, 4500),
    (1920, 1080, 60, 6000),
    (2560, 1440, 60, 9000),
    (3840, 2160, 60, 16000),
];
/// The automatic bitrate of H.264 never goes below this, for a small
/// window at a low frame rate.
const AUTO_MIN_KBPS: f64 = 1000.0;

/// The automatic bitrate in kbit/s for a stream encoded at this size and
/// frame rate: interpolated between [`AUTO_POINTS`] by pixel rate, below
/// 720p30 along the first segment down to [`AUTO_MIN_KBPS`], and no more
/// than 4K60's above it. AV1 needs about a third less. Rounded to 100
/// kbit/s.
pub fn auto_bitrate(codec: Codec, width: u32, height: u32, fps: u32) -> u32 {
    let rate = |w: u32, h: u32, f: u32| f64::from(w) * f64::from(h) * f64::from(f.max(1));
    let pixels = rate(width, height, fps).max(1.0).ln();
    let points = AUTO_POINTS.map(|(w, h, f, kbps)| (rate(w, h, f).ln(), f64::from(kbps).ln()));
    // The segment the pixel rate falls in, or the first one below it.
    let (lo, hi) = points
        .windows(2)
        .map(|s| (s[0], s[1]))
        .find(|(_, hi)| pixels <= hi.0)
        .unwrap_or((points[points.len() - 2], points[points.len() - 1]));
    let t = (pixels - lo.0) / (hi.0 - lo.0);
    let max = points[points.len() - 1].1.exp();
    let h264 = (lo.1 + t * (hi.1 - lo.1)).exp().clamp(AUTO_MIN_KBPS, max);
    let kbps = match codec {
        Codec::H264 => h264,
        Codec::Av1 => h264 * 2.0 / 3.0,
    };
    ((kbps / 100.0).round() * 100.0) as u32
}

/// What decides which encoders work, so a `report` can be kept until it
/// changes: the GStreamer version; the candidates installed (the hardware
/// plugins register an element only for a GPU that has the encoder), each
/// with the converter its probe runs and whether that converter's elements
/// are installed (some need more than the driver); and on Linux the GPUs,
/// their kernel drivers and the VA-API drivers. One line each.
pub fn fingerprint() -> String {
    let mut lines = vec![format!("gstreamer {}", gst::version_string())];
    let mut converters = std::collections::BTreeSet::new();
    for c in CANDIDATES.iter().filter(|c| c.installed()) {
        let upload = c.upload_description(None);
        converters.extend(
            upload
                .split('!')
                .filter_map(|e| e.split_whitespace().next())
                .map(str::to_owned),
        );
        lines.push(format!("element {}: {upload}", c.factory));
    }
    lines.extend(converters.into_iter().map(|e| {
        let installed = gst::ElementFactory::find(&e).is_some();
        format!("converter {e} {installed}")
    }));
    #[cfg(target_os = "linux")]
    lines.extend(linux_drivers());
    lines.join("\n")
}

/// The GPUs (PCI IDs and kernel driver of each render node), the NVIDIA
/// driver version, and the VA-API drivers with their size and time, which
/// change when Mesa is updated or swapped for another build.
#[cfg(target_os = "linux")]
fn linux_drivers() -> Vec<String> {
    use std::fs;
    let read = |p: std::path::PathBuf| {
        fs::read_to_string(p)
            .map(|s| s.trim().to_owned())
            .unwrap_or_default()
    };
    let mut lines = vec![];
    if let Ok(dir) = fs::read_dir("/sys/class/drm") {
        for e in dir.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if !name.starts_with("renderD") {
                continue;
            }
            let dev = e.path().join("device");
            let driver = fs::read_link(dev.join("driver"))
                .ok()
                .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
                .unwrap_or_default();
            lines.push(format!(
                "gpu {name} {}:{} {driver}",
                read(dev.join("vendor")),
                read(dev.join("device"))
            ));
        }
    }
    let nvidia = read("/sys/module/nvidia/version".into());
    if !nvidia.is_empty() {
        lines.push(format!("nvidia {nvidia}"));
    }
    let mut dirs: Vec<String> = std::env::var("LIBVA_DRIVERS_PATH")
        .map(|v| v.split(':').map(str::to_owned).collect())
        .unwrap_or_default();
    dirs.extend(
        [
            "/usr/lib/dri",
            "/usr/lib64/dri",
            "/usr/lib/x86_64-linux-gnu/dri",
            "/usr/lib/aarch64-linux-gnu/dri",
        ]
        .map(String::from),
    );
    for dir in dirs {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if !name.ends_with("_drv_video.so") {
                continue;
            }
            // Following links: Mesa's drivers link to one library.
            if let Ok(m) = fs::metadata(e.path()) {
                let modified = m
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_secs());
                lines.push(format!("va {dir}/{name} {} {modified}", m.len()));
            }
        }
    }
    lines.sort();
    lines
}

/// Every candidate for this platform and whether it works here.
pub fn report() -> Vec<(&'static Candidate, Result<(), String>)> {
    CANDIDATES
        .iter()
        .map(|c| {
            (
                c,
                if c.installed() {
                    c.probe().map_err(|e| format!("{e:#}"))
                } else {
                    Err("not installed".into())
                },
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_bitrate_meets_the_points() {
        for (w, h, fps, kbps) in AUTO_POINTS {
            assert_eq!(auto_bitrate(Codec::H264, w, h, fps), kbps, "{w}x{h}@{fps}");
        }
        assert_eq!(auto_bitrate(Codec::Av1, 1280, 720, 30), 2000);
        assert_eq!(auto_bitrate(Codec::Av1, 1920, 1080, 60), 4000);
        assert_eq!(auto_bitrate(Codec::Av1, 2560, 1440, 60), 6000);
        assert_eq!(auto_bitrate(Codec::Av1, 3840, 2160, 60), 10700);
    }

    #[test]
    fn auto_bitrate_follows_the_size() {
        // 2560x1600 at 1080p: a little less than 1080p60.
        assert_eq!(auto_bitrate(Codec::H264, 1728, 1080, 60), 5700);
        // 720p60 lies between 720p30 and 1080p30.
        assert_eq!(auto_bitrate(Codec::H264, 1280, 720, 60), 4200);
        // An ultrawide 5120x1440 at its own size, between 1440p and 4K.
        assert_eq!(auto_bitrate(Codec::H264, 5120, 1440, 60), 14700);
        // Odd sizes (cupstream-cli --height 719) sit next to even ones.
        let odd = auto_bitrate(Codec::H264, 1277, 719, 30);
        assert!((2900..=3000).contains(&odd), "{odd}");
        // More pixels never get fewer bits.
        let mut last = 0;
        for h in (2..=2400).step_by(2) {
            let kbps = auto_bitrate(Codec::H264, h * 16 / 9, h, 60);
            assert!(kbps >= last, "{h}p: {kbps} < {last}");
            last = kbps;
        }
    }

    #[test]
    fn auto_bitrate_is_clamped() {
        // Below 720p30, along the first segment, down to the floor.
        assert_eq!(auto_bitrate(Codec::H264, 640, 360, 30), 1500);
        assert_eq!(auto_bitrate(Codec::H264, 320, 240, 30), 1000);
        assert_eq!(auto_bitrate(Codec::H264, 2, 2, 1), 1000);
        assert_eq!(auto_bitrate(Codec::H264, 0, 0, 0), 1000);
        assert_eq!(auto_bitrate(Codec::Av1, 2, 2, 1), 700);
        // Above 4K60, no more than 4K60.
        assert_eq!(auto_bitrate(Codec::H264, 3840, 2160, 120), 16000);
        assert_eq!(auto_bitrate(Codec::H264, 7680, 4320, 60), 16000);
        assert_eq!(auto_bitrate(Codec::Av1, 7680, 4320, 60), 10700);
    }

    /// The H.264 profile the encoder's output really has (from its SPS),
    /// encoding through the stream's converter into `profile`'s caps.
    fn encoded_profile(cand: &Candidate, profile: Profile) -> anyhow::Result<String> {
        let desc = format!(
            "videotestsrc num-buffers=10 ! video/x-raw,width=640,height=360,framerate=30/1 ! {} ! {} name=enc ! capsfilter caps=\"{}\" ! h264parse ! appsink name=out",
            cand.upload_description(None),
            cand.factory,
            cand.output_caps(profile)
        );
        let pipeline = gst::parse::launch(&desc)?
            .downcast::<gst::Pipeline>()
            .map_err(|_| anyhow!("not a pipeline"))?;
        let enc = pipeline.by_name("enc").expect("named in the description");
        configure(
            &enc,
            &Settings {
                bitrate_kbps: 1000,
                fps: 30,
                keyframe_secs: 1,
            },
        );
        let sink = pipeline
            .by_name("out")
            .expect("named in the description")
            .downcast::<gst_app::AppSink>()
            .map_err(|_| anyhow!("not an appsink"))?;
        pipeline.set_state(gst::State::Playing)?;
        let sample = sink.try_pull_sample(gst::ClockTime::from_seconds(10));
        let _ = pipeline.set_state(gst::State::Null);
        let caps = sample
            .as_ref()
            .and_then(|s| s.caps())
            .ok_or_else(|| anyhow!("no frame"))?;
        Ok(caps
            .structure(0)
            .and_then(|s| s.get::<String>("profile").ok())
            .unwrap_or_default())
    }

    /// The stream is High where the encoder offers it, and the low-quality
    /// version Constrained Baseline. Given a list of profiles, NVENC took
    /// Constrained Baseline for both.
    #[test]
    fn h264_profiles() {
        crate::init().unwrap();
        let mut tried = 0;
        for name in ["x264enc", "openh264enc", "vah264enc", "nvh264enc"] {
            let Some(cand) = Candidate::by_factory(name).filter(|c| c.probe().is_ok()) else {
                continue;
            };
            tried += 1;
            // OpenH264's High is Constrained High: no B-frames, which the
            // stream has none of anyway.
            let best: &[&str] = if cand.offers_high() {
                &["high", "constrained-high"]
            } else {
                &["main", "constrained-baseline"]
            };
            let got = encoded_profile(cand, Profile::Best)
                .unwrap_or_else(|e| panic!("{name} for the stream: {e:#}"));
            assert!(best.contains(&got.as_str()), "{name} for the stream: {got}");
            let got = encoded_profile(cand, Profile::Compatible)
                .unwrap_or_else(|e| panic!("{name} for the low-quality version: {e:#}"));
            assert_eq!(
                got, "constrained-baseline",
                "{name} for the low-quality version"
            );
        }
        assert!(tried > 0, "no H.264 encoder to test with");
    }
}
