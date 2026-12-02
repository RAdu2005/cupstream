//! One OpenGL display, and a context to share with, for the capture's
//! pipeline and the publishing pipeline (NVENC on Linux). The capture copies
//! each frame into a GL texture, which the frame clock hands to the
//! publishing pipeline; with the display and a context shared, the
//! publishing pipeline's GL elements use that texture as it is. Without it
//! each pipeline opens a display of its own, and every frame would go
//! through system memory between them.

use anyhow::Context as _;
use gst_gl::prelude::*;

/// The GStreamer contexts that give GL elements the shared display and the
/// context to share with. Set on a pipeline, they reach the elements added
/// to it later too.
pub(crate) fn shared_contexts() -> anyhow::Result<Vec<gst::Context>> {
    let display = gst_gl::GLDisplay::new();
    let context = gst_gl::GLContext::new(&display);
    context
        .create(None::<&gst_gl::GLContext>)
        .context("creating an OpenGL context")?;
    let mut with_display = gst::Context::new(gst_gl::GL_DISPLAY_CONTEXT_TYPE, true);
    with_display
        .get_mut()
        .expect("just created")
        .set_gl_display(Some(&display));
    let mut with_context = gst::Context::new("gst.gl.app_context", true);
    with_context
        .get_mut()
        .expect("just created")
        .structure_mut()
        .set("context", &context);
    Ok(vec![with_display, with_context])
}
