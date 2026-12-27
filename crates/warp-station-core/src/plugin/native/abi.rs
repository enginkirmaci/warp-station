//! Native plugin ABI v1 host loader.
//!
//! The host loads the private cache copy of a plugin library with
//! `libloading`, checks its exported `warp_plugin_abi_version`, and calls the
//! C ABI exports `warp_plugin_call` and `warp_plugin_free`. The plugin owns its
//! exported panic boundary; the host validates every response before using it.
//! This module is the only place that touches the dynamic loader.

use crate::plugin::PluginError;
use libloading::{Library, Symbol};
use std::path::Path;

use super::screen::NATIVE_MAX_RESPONSE_BYTES;

/// The buffer a plugin returns from `warp_plugin_call`. Plugin allocates it and
/// frees it through its own `warp_plugin_free` export.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub(crate) struct WarpPluginBuffer {
    pub ptr: *mut u8,
    pub len: usize,
}

type AbiVersionFn = unsafe extern "C" fn() -> u32;
type CallFn = unsafe extern "C" fn(request: *const u8, request_len: usize) -> WarpPluginBuffer;
type FreeFn = unsafe extern "C" fn(response: WarpPluginBuffer);

/// One loaded native plugin library as the worker needs it.
pub(crate) trait NativeLibrary: Send {
    /// The value returned by the library's `warp_plugin_abi_version` export.
    fn abi_version(&self) -> u32;
    /// Call the library's `warp_plugin_call` export and copy its response,
    /// freeing the plugin buffer with the library's `warp_plugin_free` export.
    fn call(&self, request: &[u8]) -> Result<Vec<u8>, PluginError>;
}

/// The loader seam: production loads a cdylib, tests substitute a scripted
/// library without touching the dynamic loader.
pub(crate) trait NativeLibraryLoader: Send + Sync {
    fn load(&self, path: &Path) -> Result<Box<dyn NativeLibrary>, PluginError>;
}

/// The production loader: opens a private library copy with `libloading`.
pub(crate) struct CdylibLoader;

impl NativeLibraryLoader for CdylibLoader {
    fn load(&self, path: &Path) -> Result<Box<dyn NativeLibrary>, PluginError> {
        // SAFETY: the path is a private copy staged from an installed, validated
        // native plugin package. Loading it maps the library and runs its init
        // hooks, which is the native plugin contract.
        let library = unsafe { Library::new(path) }.map_err(|err| {
            PluginError::new(format!(
                "could not load native library {}: {err}",
                path.display()
            ))
        })?;
        // SAFETY: `warp_plugin_abi_version` is the C ABI export every native
        // library must provide; the copied function pointer stays valid while
        // `library` is held.
        let abi_version = unsafe {
            let symbol: Symbol<'_, AbiVersionFn> = library
                .get(b"warp_plugin_abi_version\0")
                .map_err(|err| missing_export(path, "warp_plugin_abi_version", &err))?;
            *symbol
        };
        // SAFETY: `warp_plugin_call` is the C ABI request export.
        let call = unsafe {
            let symbol: Symbol<'_, CallFn> = library
                .get(b"warp_plugin_call\0")
                .map_err(|err| missing_export(path, "warp_plugin_call", &err))?;
            *symbol
        };
        // SAFETY: `warp_plugin_free` is the C ABI buffer release export.
        let free = unsafe {
            let symbol: Symbol<'_, FreeFn> = library
                .get(b"warp_plugin_free\0")
                .map_err(|err| missing_export(path, "warp_plugin_free", &err))?;
            *symbol
        };
        Ok(Box::new(Cdylib {
            _library: library,
            abi_version,
            call,
            free,
        }))
    }
}

fn missing_export(path: &Path, symbol: &str, err: &dyn std::fmt::Display) -> PluginError {
    PluginError::new(format!(
        "native library {} does not export {symbol}: {err}",
        path.display()
    ))
}

struct Cdylib {
    /// Declared first so the library is unloaded before any other field.
    _library: Library,
    abi_version: AbiVersionFn,
    call: CallFn,
    free: FreeFn,
}

/// Frees a plugin response buffer on every return path.
struct ResponseGuard {
    buffer: WarpPluginBuffer,
    free: FreeFn,
}

impl Drop for ResponseGuard {
    fn drop(&mut self) {
        // SAFETY: `buffer` is the value returned by this library's
        // `warp_plugin_call`; the ABI requires releasing it through the same
        // library's `warp_plugin_free` exactly once.
        unsafe { (self.free)(self.buffer) };
    }
}

impl NativeLibrary for Cdylib {
    fn abi_version(&self) -> u32 {
        // SAFETY: loaded symbol with the `uint32_t(void)` C ABI signature.
        unsafe { (self.abi_version)() }
    }

    fn call(&self, request: &[u8]) -> Result<Vec<u8>, PluginError> {
        // SAFETY: `request` is a live byte slice for the duration of the call;
        // the plugin reads it as UTF-8 JSON and does not retain it. The C ABI
        // returns a plugin-owned buffer that this host releases below.
        let raw = unsafe { (self.call)(request.as_ptr(), request.len()) };
        if raw.ptr.is_null() && raw.len > 0 {
            // An invalid pointer cannot be passed to `warp_plugin_free`
            // without risking undefined behaviour in the plugin.
            return Err(PluginError::new(
                "native plugin returned an invalid response buffer",
            ));
        }
        let _guard = ResponseGuard {
            buffer: raw,
            free: self.free,
        };
        if raw.len > NATIVE_MAX_RESPONSE_BYTES {
            return Err(PluginError::new(format!(
                "native plugin response exceeds the {NATIVE_MAX_RESPONSE_BYTES} byte limit"
            )));
        }
        if raw.len == 0 {
            return Ok(Vec::new());
        }
        // SAFETY: the plugin returned a non-null pointer to `raw.len` readable
        // bytes; the guard keeps the allocation alive until after the copy. A
        // u8 slice has no alignment requirement.
        let bytes = unsafe { std::slice::from_raw_parts(raw.ptr, raw.len) };
        Ok(bytes.to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn loading_a_missing_library_is_reported_with_its_path() {
        let dir = tempfile::tempdir().expect("temp dir");
        let missing = dir.path().join("missing.so");
        let err = CdylibLoader
            .load(&missing)
            .err()
            .expect("missing library must fail");
        assert!(
            err.message().contains("could not load native library"),
            "{err}"
        );
        assert!(err.message().contains("missing.so"), "{err}");
    }

    #[test]
    fn loading_a_file_that_is_not_a_library_is_reported() {
        let dir = tempfile::tempdir().expect("temp dir");
        let file = dir.path().join("not-a-library.so");
        fs::write(&file, b"not a dynamic library").expect("write file");
        let err = CdylibLoader
            .load(&file)
            .err()
            .expect("non-library file must fail");
        assert!(
            err.message().contains("could not load native library"),
            "{err}"
        );
        assert!(err.message().contains("not-a-library.so"), "{err}");
    }
}
