//! Workspace-specific views.
//!
//! Each module owns the layout and content of one workspace's panes. The
//! generic tiling renderer in [`crate::render`] continues to provide pane
//! borders, focus, zoom, and mouse geometry; a workspace module only fills the
//! pane bodies.

pub mod markets;
pub mod research;
