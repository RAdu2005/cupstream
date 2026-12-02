//! One VA display for the capture's pipeline and the publishing pipeline
//! (VA-API). The capture copies each frame into a VA surface, which the
//! frame clock hands to the publishing pipeline; with the display shared,
//! the publishing pipeline's VA elements use that surface as it is. Each
//! pipeline opening a display of its own would make the frames cross as
//! DMA-BUF instead, which vapostproc (GStreamer 1.28) refuses to hand to an
//! appsink, and which fails to import on the other display ("invalid
//! VASurfaceID").

use anyhow::{Context as _, anyhow};
use gst::prelude::*;

/// The context type VA elements share their display with.
const DISPLAY_CONTEXT_TYPE: &str = "gst.va.display.handle";

/// The GStreamer context that gives VA elements the shared display. Set on
/// a pipeline, it reaches the elements added to it later too.
///
/// GStreamer's VA library has no Rust bindings, so the display is the one a
/// vapostproc opens: at READY it opens the default render device's, the
/// one the VA encoders use, and posts it in a context, which its pipeline
/// keeps.
pub(crate) fn shared_contexts() -> anyhow::Result<Vec<gst::Context>> {
    let pipeline = gst::Pipeline::new();
    let vpp = gst::ElementFactory::make("vapostproc")
        .build()
        .context("vapostproc is missing")?;
    pipeline.add(&vpp)?;
    let opened = pipeline.set_state(gst::State::Ready);
    let context = pipeline.context(DISPLAY_CONTEXT_TYPE);
    let _ = pipeline.set_state(gst::State::Null);
    opened.map_err(|_| anyhow!("opening the VA display"))?;
    Ok(vec![context.context("no VA display")?])
}
