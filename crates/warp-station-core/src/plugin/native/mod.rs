//! Native plugin runtime: ABI loader, worker session, screen/effect schema and
//! private library cache.
//!
//! A native plugin is a trusted package library loaded into the Station process
//! from a private cache copy. The host calls its C ABI exports from one serial
//! worker thread, validates every JSON response and only then applies the
//! screen and effects. Process plugins keep their NDJSON protocol in
//! [`crate::plugin::process`] and are unaffected by this module.

mod abi;
mod cache;
mod protocol;
mod screen;
mod session;

pub use cache::{clear_plugin_cache, sweep_plugin_cache};
pub use protocol::{NativeActionValue, NativeScreenUpdate};
pub use screen::{
    NATIVE_MAX_RESPONSE_BYTES, NativeBlock, NativeChoice, NativeChoiceStyle, NativeEffect,
    NativeField, NativeFigure, NativeGalleryItem, NativeInput, NativeInputKind, NativeMetric,
    NativeRect, NativeRow, NativeRowButton, NativeScreen, NativeSeverity, NativeSwitch,
    NativeToastKind,
};
pub use session::{NativeLaunch, NativeSession};
