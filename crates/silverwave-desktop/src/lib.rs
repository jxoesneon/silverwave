//! `silverwave-desktop` — native desktop GUI for SilverWave on Martensite
//! (`10-SPEC-GUI-MARTENSITE` M1–M4). The library half is headless-testable
//! (arena + layout + paint list + TinySkia rasterization, no window/GPU);
//! the binary half runs a hand-rolled winit host (mirroring the
//! Martensite runner pipeline) so the MCP dev channel can attach.

#![forbid(unsafe_code)]

/// Hand-rolled winit host, renderer auto-detection, root factory, launch mapping.
pub mod app;
/// Live audio bridge (Slot 4; stub until the cpal thread lands).
pub mod audio;
/// `DesktopBackend` trait + `InProcessBackend`.
pub mod backend;
/// Daemon backend client (Slot 4; stub with local fallback).
pub mod daemon_client;
/// Pure `DrawCmd` -> `PaintList` translation.
pub mod draw_translate;
/// Code editor pane with overlays and §4.3 keybindings.
pub mod editor;
/// Root shell widget (Flex delegate + signal reconcile).
pub mod shell;
/// Inline slider rows/panel.
pub mod sliders;
/// Interactive tour panel.
pub mod tour;
/// Tracker phrase grid panel.
pub mod tracker;
/// Transport bar.
pub mod transport;
/// Viz canvas + tab strip.
pub mod viz_canvas;

pub use backend::{BackendEvent, BackendKind, DesktopBackend, InProcessBackend};
pub use daemon_client::DaemonBackend;
pub use shell::{ShellSignals, SilverWaveShell};

/// Returns the crate version of `silverwave-desktop`.
pub const fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}
