//! Private loadable copies of installed native plugin libraries.
//!
//! A native library is never loaded from the installed package folder. The
//! host copies the platform library into `plugin-cache/<id>/<session>/<file>`
//! and loads that copy, so the installed package stays replaceable and
//! uninstallable — on Windows too — while the library is mapped. Each copy
//! removes its own directory when the loaded library is dropped, and Station
//! sweeps leftovers at startup and clears a plugin's cache on unload.

use crate::plugin::PluginError;
use crate::plugin::manifest::validate_plugin_id;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// A staged library copy whose directory is removed on drop.
#[derive(Debug)]
pub(crate) struct StagedLibrary {
    path: PathBuf,
    dir: PathBuf,
}

impl StagedLibrary {
    /// The copied library file that the loader opens.
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for StagedLibrary {
    fn drop(&mut self) {
        match fs::remove_dir_all(&self.dir) {
            Ok(()) => {}
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => {
                tracing::warn!(
                    "native plugin cache copy {} could not be removed: {err}",
                    self.dir.display()
                );
            }
        }
        if let Some(parent) = self.dir.parent() {
            match fs::remove_dir(parent) {
                Ok(()) => {}
                Err(err)
                    if matches!(
                        err.kind(),
                        ErrorKind::NotFound | ErrorKind::DirectoryNotEmpty
                    ) => {}
                Err(err) => {
                    tracing::debug!(
                        "native plugin cache folder {} was left in place: {err}",
                        parent.display()
                    );
                }
            }
        }
    }
}

/// Verify that `library` is a regular file inside `package_dir` and return the
/// resolved path. The installed package is the trust boundary for native code.
pub(crate) fn validate_installed_library(
    package_dir: &Path,
    library: &Path,
) -> Result<PathBuf, PluginError> {
    let root = package_dir.canonicalize().map_err(|err| {
        PluginError::new(format!(
            "cannot resolve plugin package {}: {err}",
            package_dir.display()
        ))
    })?;
    let resolved = library.canonicalize().map_err(|err| {
        PluginError::new(format!(
            "installed plugin library {} is missing: {err}",
            library.display()
        ))
    })?;
    if !resolved.starts_with(&root) {
        return Err(PluginError::new(format!(
            "installed plugin library {} resolves outside the package",
            library.display()
        )));
    }
    let metadata = fs::metadata(&resolved).map_err(|err| {
        PluginError::new(format!(
            "installed plugin library {} cannot be read: {err}",
            library.display()
        ))
    })?;
    if !metadata.is_file() {
        return Err(PluginError::new(format!(
            "installed plugin library {} is not a file",
            library.display()
        )));
    }
    Ok(resolved)
}

/// Copy an installed native library into a fresh private cache directory under
/// `cache_root/<id>/` and return the copy. The source must be a regular file;
/// the caller has already resolved it inside the installed package.
pub(crate) fn stage_private_library(
    cache_root: &Path,
    plugin_id: &str,
    library: &Path,
) -> Result<StagedLibrary, PluginError> {
    validate_plugin_id(plugin_id)
        .map_err(|err| PluginError::new(format!("cannot cache native plugin library: {err}")))?;
    let source = library.canonicalize().map_err(|err| {
        PluginError::new(format!(
            "installed plugin library {} is missing: {err}",
            library.display()
        ))
    })?;
    let metadata = fs::metadata(&source).map_err(|err| {
        PluginError::new(format!(
            "installed plugin library {} cannot be read: {err}",
            library.display()
        ))
    })?;
    if !metadata.is_file() {
        return Err(PluginError::new(format!(
            "installed plugin library {} is not a file",
            library.display()
        )));
    }
    let file_name = source.file_name().ok_or_else(|| {
        PluginError::new(format!(
            "installed plugin library {} has no file name",
            library.display()
        ))
    })?;
    let plugin_root = cache_root.join(plugin_id);
    fs::create_dir_all(&plugin_root).map_err(|err| {
        PluginError::new(format!(
            "cannot create native plugin cache folder {}: {err}",
            plugin_root.display()
        ))
    })?;
    let dir = create_staging_dir(&plugin_root)?;
    let staged = StagedLibrary {
        path: dir.join(file_name),
        dir,
    };
    fs::copy(&source, &staged.path).map_err(|err| {
        PluginError::new(format!(
            "cannot copy plugin library {} into the plugin cache: {err}",
            library.display()
        ))
    })?;
    Ok(staged)
}

/// A fresh directory under the plugin's cache folder. The name carries the
/// process id, a timestamp and a counter so a replacement never reuses the
/// path of a library that is still mapped.
fn create_staging_dir(plugin_root: &Path) -> Result<PathBuf, PluginError> {
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    for _ in 0..32 {
        let name = format!(
            "copy-{}-{nanos:x}-{}",
            std::process::id(),
            SEQUENCE.fetch_add(1, Ordering::Relaxed)
        );
        let dir = plugin_root.join(name);
        match fs::create_dir(&dir) {
            Ok(()) => return Ok(dir),
            Err(err) if err.kind() == ErrorKind::AlreadyExists => {}
            Err(err) => {
                return Err(PluginError::new(format!(
                    "cannot create native plugin cache directory {}: {err}",
                    dir.display()
                )));
            }
        }
    }
    Err(PluginError::new(format!(
        "cannot create a native plugin cache directory under {}",
        plugin_root.display()
    )))
}

/// Remove one plugin's private cache folder and every staged copy in it.
/// Missing folders are already clean. Call this after the plugin's session
/// has shut down and unloaded its library.
pub fn clear_plugin_cache(cache_root: &Path, plugin_id: &str) -> Result<(), PluginError> {
    validate_plugin_id(plugin_id)
        .map_err(|err| PluginError::new(format!("cannot clear native plugin cache: {err}")))?;
    let dir = cache_root.join(plugin_id);
    match fs::remove_dir_all(&dir) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(err) => Err(PluginError::new(format!(
            "cannot clear native plugin cache {}: {err}",
            dir.display()
        ))),
    }
}

/// Remove every entry left under the private plugin cache root. Station calls
/// this at startup before any native session loads, so copies left by a crash
/// cannot accumulate.
pub fn sweep_plugin_cache(cache_root: &Path) -> Result<(), PluginError> {
    let entries = match fs::read_dir(cache_root) {
        Ok(entries) => entries,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(()),
        Err(err) => {
            return Err(PluginError::new(format!(
                "cannot read native plugin cache root {}: {err}",
                cache_root.display()
            )));
        }
    };
    for entry in entries {
        let entry = entry.map_err(|err| {
            PluginError::new(format!(
                "cannot read native plugin cache root {}: {err}",
                cache_root.display()
            ))
        })?;
        let path = entry.path();
        let file_type = entry.file_type().map_err(|err| {
            PluginError::new(format!(
                "cannot inspect native plugin cache entry {}: {err}",
                path.display()
            ))
        })?;
        let removed = if file_type.is_dir() {
            fs::remove_dir_all(&path)
        } else {
            fs::remove_file(&path)
        };
        if let Err(err) = removed
            && err.kind() != ErrorKind::NotFound
        {
            return Err(PluginError::new(format!(
                "cannot remove native plugin cache entry {}: {err}",
                path.display()
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn library_source(dir: &Path, bytes: &[u8]) -> PathBuf {
        let package = dir.join("package");
        let library = package.join("lib").join("libpomodoro.so");
        fs::create_dir_all(library.parent().expect("library parent")).expect("create library dir");
        fs::write(&library, bytes).expect("write library");
        library
    }

    #[test]
    fn staging_copies_the_library_into_a_private_cache_directory() {
        let dir = tempfile::tempdir().expect("temp dir");
        let cache = dir.path().join("plugin-cache");
        let library = library_source(dir.path(), b"library bytes");

        let staged = stage_private_library(&cache, "pomodoro", &library).expect("stage library");

        assert!(staged.path().is_file(), "{:?}", staged.path());
        assert_eq!(
            fs::read(staged.path()).expect("staged bytes"),
            b"library bytes"
        );
        assert!(
            staged.path().starts_with(cache.join("pomodoro")),
            "{:?}",
            staged.path()
        );
        assert_ne!(staged.path(), library);
        assert!(
            library.is_file(),
            "the installed package file stays in place"
        );
        let original = staged.path().to_path_buf();

        drop(staged);

        assert!(!original.exists(), "the cache copy is removed on drop");
        assert!(library.is_file(), "the installed package file is untouched");
        assert!(
            !cache.join("pomodoro").exists(),
            "the empty per-plugin cache folder is removed too"
        );
    }

    #[test]
    fn staging_removes_the_cache_file_after_the_installed_package_is_replaced() {
        let dir = tempfile::tempdir().expect("temp dir");
        let cache = dir.path().join("plugin-cache");
        let library = library_source(dir.path(), b"version one");
        let staged = stage_private_library(&cache, "pomodoro", &library).expect("stage library");

        fs::remove_file(&library).expect("remove installed library");
        assert!(staged.path().is_file(), "the loaded copy is independent");

        drop(staged);
        assert!(!cache.join("pomodoro").exists());
    }

    #[test]
    fn staging_uses_a_distinct_directory_for_every_copy() {
        let dir = tempfile::tempdir().expect("temp dir");
        let cache = dir.path().join("plugin-cache");
        let library = library_source(dir.path(), b"library bytes");

        let first = stage_private_library(&cache, "pomodoro", &library).expect("first copy");
        let second = stage_private_library(&cache, "pomodoro", &library).expect("second copy");
        assert_ne!(first.dir, second.dir);
        assert_ne!(first.path(), second.path());

        let first_dir = first.dir.clone();
        drop(first);
        assert!(!first_dir.exists());
        assert!(second.path().is_file(), "the other copy is independent");
        assert!(cache.join("pomodoro").exists());

        drop(second);
        assert!(!cache.join("pomodoro").exists());
    }

    #[test]
    fn staging_rejects_missing_non_file_and_unsafe_inputs() {
        let dir = tempfile::tempdir().expect("temp dir");
        let cache = dir.path().join("plugin-cache");

        let missing = dir.path().join("missing.so");
        let err = stage_private_library(&cache, "pomodoro", &missing).expect_err("missing library");
        assert!(err.message().contains("missing"), "{err}");

        let not_file = dir.path().join("folder");
        fs::create_dir_all(&not_file).expect("create folder");
        let err = stage_private_library(&cache, "pomodoro", &not_file).expect_err("directory");
        assert!(err.message().contains("not a file"), "{err}");

        let library = library_source(dir.path(), b"library bytes");
        let err =
            stage_private_library(&cache, "../escape", &library).expect_err("unsafe plugin id");
        assert!(err.message().contains("plugin id"), "{err}");
    }

    #[test]
    fn installed_library_validation_requires_a_regular_file_inside_the_package() {
        let dir = tempfile::tempdir().expect("temp dir");
        let package = dir.path().join("package");
        fs::create_dir_all(package.join("lib")).expect("package lib");
        let library = package.join("lib").join("libpomodoro.so");
        fs::write(&library, b"library").expect("write library");
        let resolved = validate_installed_library(&package, &library).expect("valid library");
        assert!(resolved.starts_with(package.canonicalize().expect("canonical package")));

        let outside = dir.path().join("outside.so");
        fs::write(&outside, b"library").expect("write outside");
        let err = validate_installed_library(&package, &outside).expect_err("outside package");
        assert!(err.message().contains("outside the package"), "{err}");

        let folder = package.join("lib").join("folder");
        fs::create_dir_all(&folder).expect("folder");
        let err = validate_installed_library(&package, &folder).expect_err("not a file");
        assert!(err.message().contains("not a file"), "{err}");

        let missing = package.join("lib").join("missing.so");
        let err = validate_installed_library(&package, &missing).expect_err("missing library");
        assert!(err.message().contains("missing"), "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn installed_library_validation_rejects_a_symlink_outside_the_package() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().expect("temp dir");
        let package = dir.path().join("package");
        fs::create_dir_all(package.join("lib")).expect("package lib");
        let outside = dir.path().join("outside.so");
        fs::write(&outside, b"library").expect("write outside");
        let link = package.join("lib").join("libpomodoro.so");
        symlink(&outside, &link).expect("symlink");
        let err = validate_installed_library(&package, &link).expect_err("escaping symlink");
        assert!(err.message().contains("outside the package"), "{err}");
    }

    #[test]
    fn clearing_one_plugin_cache_leaves_other_plugins_and_data_alone() {
        let dir = tempfile::tempdir().expect("temp dir");
        let cache = dir.path().join("plugin-cache");
        let library = library_source(dir.path(), b"library bytes");
        let pomodoro = stage_private_library(&cache, "pomodoro", &library).expect("pomodoro copy");
        let other = stage_private_library(&cache, "other", &library).expect("other copy");
        let data = dir.path().join("plugin-data").join("pomodoro");
        fs::create_dir_all(&data).expect("data dir");
        fs::write(data.join("state.json"), b"{}").expect("state");

        clear_plugin_cache(&cache, "pomodoro").expect("clear cache");

        assert!(!cache.join("pomodoro").exists());
        assert!(other.path().is_file());
        assert!(data.join("state.json").is_file());
        clear_plugin_cache(&cache, "pomodoro").expect("clearing an empty cache is fine");
        drop(pomodoro);
        drop(other);
    }

    #[test]
    fn sweeping_removes_stale_entries_and_tolerates_a_missing_root() {
        let dir = tempfile::tempdir().expect("temp dir");
        let cache = dir.path().join("plugin-cache");
        sweep_plugin_cache(&cache).expect("missing cache root is clean");

        fs::create_dir_all(cache.join("pomodoro").join("copy-old")).expect("stale copy");
        fs::write(
            cache
                .join("pomodoro")
                .join("copy-old")
                .join("libpomodoro.so"),
            b"old",
        )
        .expect("stale library");
        fs::write(cache.join("stray"), b"stray").expect("stray file");
        fs::create_dir_all(cache.join("other")).expect("other cache");

        sweep_plugin_cache(&cache).expect("sweep");

        assert!(cache.is_dir(), "the cache root itself stays");
        assert!(!cache.join("pomodoro").exists());
        assert!(!cache.join("stray").exists());
        assert!(!cache.join("other").exists());
    }
}
