//! Shared fixtures for the app probes.
//!
//! Warp Station's readiness gate resolves the companion `warp-agent-cli` beside
//! the registered `warp-agent` executable. Probes touching the AI surface or a
//! window action use these helpers to install a tiny fake GUI and companion in
//! the scratch home, so the gate opens without a real installation and nothing
//! ever runs a real Warp Agent.

#![allow(dead_code)]

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use warp_station_core::plugin::{NativeBlock, NativeScreen, PluginAction};
use warpui_kit_platform::packages::{PackageId, PackageRecord, PackageRegistry, PackageSource};

/// Write one fake executable script. On Unix it is chmod 0755; on Windows an
/// existing file is enough for the registry's executable check.
pub fn write_script(path: &Path, body: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("create fake executable parent");
    }
    std::fs::write(path, body).expect("write fake executable");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mut permissions = std::fs::metadata(path)
            .expect("fake executable metadata")
            .permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(path, permissions).expect("chmod fake executable");
    }
}

/// Write a scratch app registry naming `exe` as the suite's `warp-agent`.
pub fn write_registry(home: &Path, exe: &Path) {
    let registry = home.join(".warp").join("apps.json");
    if let Some(parent) = registry.parent() {
        std::fs::create_dir_all(parent).expect("create registry parent");
    }
    let mut apps = warpui_kit_platform::registry::AppsFile::default();
    apps.set("warp-agent", exe);
    warpui_kit_platform::registry::write_at(&registry, &apps).expect("write scratch registry");
}

/// Install a fake `warp-agent` GUI and its companion `warp-agent-cli` beside
/// it in `home`, and point the scratch registry at the GUI. Returns the GUI
/// path and the companion path.
pub fn install_fake_warp_agent(home: &Path) -> (PathBuf, PathBuf) {
    let bin = home.join("bin");
    let gui = bin.join(warpui_kit_platform::sibling::exe_name("warp-agent"));
    let cli = bin.join(warpui_kit_platform::sibling::exe_name("warp-agent-cli"));
    write_script(&gui, "#!/bin/sh\nexit 0\n");
    write_script(&cli, "#!/bin/sh\nexit 0\n");
    write_registry(home, &gui);
    (gui, cli)
}

/// The platform key `plugin.json` uses for the current target.
pub fn native_platform_key() -> &'static str {
    if cfg!(windows) { "windows" } else { "linux" }
}

/// The platform name the shared package registry uses for the current target.
pub fn native_platform_name() -> &'static str {
    if cfg!(windows) {
        "windows-x64"
    } else {
        "linux-x64"
    }
}

fn cargo_binary() -> OsString {
    std::env::var_os("CARGO")
        .or_else(|| option_env!("CARGO").map(OsString::from))
        .unwrap_or_else(|| OsString::from("cargo"))
}

fn target_tmp_base() -> PathBuf {
    option_env!("CARGO_TARGET_TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("warp-station-probe-targets"))
}

/// Build one dependency-free test cdylib with the local Cargo and a private
/// target directory under the test target temp folder. The build is offline
/// and lockfile-pinned, so no network or shared repository target is touched.
fn build_test_library(manifest: &str, target_name: &str, lib_name: &str) -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let manifest_path = root.join(manifest);
    let target_dir = target_tmp_base().join(target_name);
    std::fs::create_dir_all(&target_dir).expect("create test plugin target dir");
    let output = Command::new(cargo_binary())
        .arg("build")
        .arg("--release")
        .arg("--locked")
        .arg("--offline")
        .arg("--manifest-path")
        .arg(&manifest_path)
        .arg("--target-dir")
        .arg(&target_dir)
        .output()
        .expect("run cargo to build the test native plugin");
    assert!(
        output.status.success(),
        "native plugin build failed for {}:\n{}",
        manifest_path.display(),
        String::from_utf8_lossy(&output.stderr)
    );
    let library = target_dir.join("release").join(format!(
        "{}{lib_name}{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    ));
    assert!(
        library.is_file(),
        "native plugin library missing at {}",
        library.display()
    );
    library
}

/// The test-only native fixture cdylib, compiled once per probe process.
pub fn native_fixture_library() -> &'static Path {
    static LIBRARY: OnceLock<PathBuf> = OnceLock::new();
    LIBRARY.get_or_init(|| {
        build_test_library(
            "tests/fixtures/native_plugin/Cargo.toml",
            "native-fixture-target",
            "warp_native_fixture",
        )
    })
}

/// One of the real first-party tool plugin cdylibs, built once per probe
/// process from its own locked package into a private target directory.
pub fn tool_plugin_library(id: &str) -> PathBuf {
    use std::sync::Mutex;
    static LIBRARIES: OnceLock<Mutex<std::collections::HashMap<String, PathBuf>>> = OnceLock::new();
    let map = LIBRARIES.get_or_init(|| Mutex::new(std::collections::HashMap::new()));
    let mut guard = map.lock().expect("tool plugin library cache poisoned");
    if let Some(path) = guard.get(id) {
        return path.clone();
    }
    let lib_name = match id {
        "formatters" => "formatters",
        "clipboard-password" => "clipboard_password",
        "nuget-local" => "nuget_local",
        "snapit" => "snapit",
        "keep-awake" => "keep_awake",
        other => panic!("unknown tool plugin id {other}"),
    };
    let library = build_test_library(
        &format!("plugins/{id}/Cargo.toml"),
        &format!("{id}-plugin-target"),
        lib_name,
    );
    guard.insert(id.to_string(), library.clone());
    library
}

/// The real `plugins/pomodoro` cdylib, built once per probe process from its
/// own locked package into a private target directory.
pub fn pomodoro_plugin_library() -> &'static Path {
    static LIBRARY: OnceLock<PathBuf> = OnceLock::new();
    LIBRARY.get_or_init(|| {
        build_test_library(
            "plugins/pomodoro/Cargo.toml",
            "pomodoro-plugin-target",
            "pomodoro",
        )
    })
}

/// Install one native plugin package under the scratch home's Station plugin
/// root and register its `plugin:<id>` record in the shared package registry.
/// The library is copied to `lib/<artifact name>` and the manifest declares
/// that relative path with ABI version 1. No app or other package is required.
pub fn install_native_plugin_package_with_manifest(
    home: &Path,
    id: &str,
    name: &str,
    description: &str,
    version: &str,
    library_source: &Path,
) -> PathBuf {
    let dir = home.join(".warp").join("station").join("plugins").join(id);
    let relative = Path::new("lib").join(
        library_source
            .file_name()
            .expect("native library source has a file name"),
    );
    let library = dir.join(&relative);
    if dir.exists() {
        std::fs::remove_dir_all(&dir).expect("replace existing plugin package dir");
    }
    std::fs::create_dir_all(library.parent().expect("library parent"))
        .expect("create plugin library dir");
    std::fs::copy(library_source, &library).expect("copy native plugin library");
    let relative_text = relative.to_string_lossy().replace('\\', "/");
    let mut library_map = serde_json::Map::new();
    library_map.insert(
        native_platform_key().to_string(),
        serde_json::Value::String(relative_text),
    );
    let manifest = serde_json::json!({
        "schema_version": 1,
        "id": id,
        "name": name,
        "description": description,
        "version": version,
        "library": library_map,
        "abi_version": 1,
    });
    std::fs::write(
        dir.join("plugin.json"),
        serde_json::to_string_pretty(&manifest).expect("encode native plugin manifest"),
    )
    .expect("write native plugin.json");
    let mut record = PackageRecord::new(
        PackageId::plugin(id).expect("valid plugin id"),
        name,
        version,
        native_platform_name(),
        PackageSource::Channel {
            channel: "stable".into(),
        },
    );
    record.install_dir = Some(dir.clone());
    record.files = vec![dir.join("plugin.json"), library];
    record.requires = Vec::new();
    PackageRegistry::open()
        .update(|file| {
            file.insert(record)?;
            Ok(())
        })
        .expect("register native plugin package");
    dir
}

/// Install a native fixture package whose manifest description is derived
/// from its name.
pub fn install_native_plugin_package(
    home: &Path,
    id: &str,
    name: &str,
    version: &str,
    library_source: &Path,
) -> PathBuf {
    install_native_plugin_package_with_manifest(
        home,
        id,
        name,
        &format!("{name} native plugin"),
        version,
        library_source,
    )
}

/// Install a native tool-surface (`surface: "tools"`) plugin package under
/// the scratch home and register its `plugin:<id>` record. `extra_manifest`
/// is merged into the generated manifest (for example `platforms` or
/// `requires`), and `requires` is also recorded on the package record so the
/// dependency gate is exercised through the shared registry.
pub fn install_tool_plugin_package(
    home: &Path,
    id: &str,
    name: &str,
    library_source: &Path,
    extra_manifest: serde_json::Value,
    requires: &[&str],
) -> PathBuf {
    let dir = home.join(".warp").join("station").join("plugins").join(id);
    let relative = Path::new("lib").join(
        library_source
            .file_name()
            .expect("native library source has a file name"),
    );
    let library = dir.join(&relative);
    if dir.exists() {
        std::fs::remove_dir_all(&dir).expect("replace existing plugin package dir");
    }
    std::fs::create_dir_all(library.parent().expect("library parent"))
        .expect("create plugin library dir");
    std::fs::copy(library_source, &library).expect("copy native plugin library");
    let relative_text = relative.to_string_lossy().replace('\\', "/");
    let mut library_map = serde_json::Map::new();
    library_map.insert(
        native_platform_key().to_string(),
        serde_json::Value::String(relative_text),
    );
    let mut manifest = serde_json::json!({
        "schema_version": 1,
        "id": id,
        "name": name,
        "description": format!("{name} native plugin"),
        "version": "1.0.0",
        "surface": "tools",
        "library": library_map,
        "abi_version": 1,
    });
    if let (Some(manifest), Some(extra)) = (manifest.as_object_mut(), extra_manifest.as_object()) {
        for (key, value) in extra {
            manifest.insert(key.clone(), value.clone());
        }
    }
    std::fs::write(
        dir.join("plugin.json"),
        serde_json::to_string_pretty(&manifest).expect("encode native plugin manifest"),
    )
    .expect("write native plugin.json");
    let mut record = PackageRecord::new(
        PackageId::plugin(id).expect("valid plugin id"),
        name,
        "1.0.0",
        native_platform_name(),
        PackageSource::Channel {
            channel: "stable".into(),
        },
    );
    record.install_dir = Some(dir.clone());
    record.files = vec![dir.join("plugin.json"), library];
    record.requires = requires
        .iter()
        .map(|text| PackageId::parse(text).expect("requirement id"))
        .collect();
    PackageRegistry::open()
        .update(|file| {
            file.insert(record)?;
            Ok(())
        })
        .expect("register native plugin package");
    dir
}

/// Remove one native plugin package record and its installed folder. The
/// plugin's data folder is intentionally untouched.
pub fn remove_native_plugin_package(home: &Path, id: &str) {
    let package_id = PackageId::plugin(id).expect("valid plugin id");
    PackageRegistry::open()
        .update(|file| {
            file.remove(&package_id);
            Ok(())
        })
        .expect("remove native plugin package");
    let _ = std::fs::remove_dir_all(home.join(".warp").join("station").join("plugins").join(id));
}

/// Poll `check` until it answers `Some` or `timeout` elapses.
pub fn wait_until<T>(timeout: Duration, mut check: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(value) = check() {
            return value;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for probe state"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn walk_native_blocks<'a>(blocks: &'a [NativeBlock], out: &mut Vec<&'a NativeBlock>) {
    for block in blocks {
        out.push(block);
        if let NativeBlock::Section { blocks, .. } = block {
            walk_native_blocks(blocks, out);
        }
    }
}

/// The value of the first `display` block carrying `label`.
pub fn native_display_value(screen: &NativeScreen, label: &str) -> Option<String> {
    let mut blocks = Vec::new();
    walk_native_blocks(&screen.blocks, &mut blocks);
    blocks.into_iter().find_map(|block| match block {
        NativeBlock::Display {
            label: Some(found),
            value,
        } if found == label => Some(value.clone()),
        _ => None,
    })
}

/// The label of the first `display` block.
pub fn native_display_label(screen: &NativeScreen) -> Option<String> {
    let mut blocks = Vec::new();
    walk_native_blocks(&screen.blocks, &mut blocks);
    blocks.into_iter().find_map(|block| match block {
        NativeBlock::Display { label, .. } => label.clone(),
        _ => None,
    })
}

/// The label of the first `status` block.
pub fn native_status_label(screen: &NativeScreen) -> Option<String> {
    let mut blocks = Vec::new();
    walk_native_blocks(&screen.blocks, &mut blocks);
    blocks.into_iter().find_map(|block| match block {
        NativeBlock::Status { label, .. } => Some(label.clone()),
        _ => None,
    })
}

/// The value of the first metric carrying `label`.
pub fn native_metric_value(screen: &NativeScreen, label: &str) -> Option<String> {
    let mut blocks = Vec::new();
    walk_native_blocks(&screen.blocks, &mut blocks);
    blocks.into_iter().find_map(|block| match block {
        NativeBlock::Metrics { items } => items
            .iter()
            .find(|item| item.label == label)
            .map(|item| item.value.clone()),
        _ => None,
    })
}

/// The action with `id` anywhere in the screen.
pub fn native_action<'a>(screen: &'a NativeScreen, id: &str) -> Option<&'a PluginAction> {
    let mut blocks = Vec::new();
    walk_native_blocks(&screen.blocks, &mut blocks);
    blocks.into_iter().find_map(|block| match block {
        NativeBlock::Actions { items } => items.iter().find(|item| item.id == id),
        _ => None,
    })
}

/// The value of the field with `id` anywhere in the screen.
pub fn native_field_value(screen: &NativeScreen, id: &str) -> Option<f64> {
    let mut blocks = Vec::new();
    walk_native_blocks(&screen.blocks, &mut blocks);
    blocks.into_iter().find_map(|block| match block {
        NativeBlock::Fields { items } => items
            .iter()
            .find(|item| item.id == id)
            .map(|item| item.value),
        _ => None,
    })
}

/// The value of the switch with `id` anywhere in the screen.
pub fn native_switch_value(screen: &NativeScreen, id: &str) -> Option<bool> {
    let mut blocks = Vec::new();
    walk_native_blocks(&screen.blocks, &mut blocks);
    blocks.into_iter().find_map(|block| match block {
        NativeBlock::Switches { items } => items
            .iter()
            .find(|item| item.id == id)
            .map(|item| item.value),
        _ => None,
    })
}

/// The lines of the first `log` block anywhere in the screen.
pub fn native_log_lines(screen: &NativeScreen) -> Vec<String> {
    let mut blocks = Vec::new();
    walk_native_blocks(&screen.blocks, &mut blocks);
    blocks
        .into_iter()
        .find_map(|block| match block {
            NativeBlock::Log { lines, .. } => Some(lines.clone()),
            _ => None,
        })
        .unwrap_or_default()
}

/// The text value of the `inputs` item with `id` anywhere in the screen.
pub fn native_input_value(screen: &NativeScreen, id: &str) -> Option<String> {
    let mut blocks = Vec::new();
    walk_native_blocks(&screen.blocks, &mut blocks);
    blocks.into_iter().find_map(|block| match block {
        NativeBlock::Inputs { items } => items
            .iter()
            .find(|item| item.id == id)
            .map(|item| item.value.clone()),
        _ => None,
    })
}

/// The labels of the choices block with `id`s anywhere in the screen, plus
/// which one is selected.
pub fn native_choice_selected(screen: &NativeScreen, id: &str) -> Option<bool> {
    let mut blocks = Vec::new();
    walk_native_blocks(&screen.blocks, &mut blocks);
    blocks.into_iter().find_map(|block| match block {
        NativeBlock::Choices { items, .. } => items
            .iter()
            .find(|item| item.id == id)
            .map(|item| item.selected),
        _ => None,
    })
}

/// The ids of the selected gallery items.
pub fn native_gallery_selected(screen: &NativeScreen) -> Vec<String> {
    let mut blocks = Vec::new();
    walk_native_blocks(&screen.blocks, &mut blocks);
    blocks
        .into_iter()
        .find_map(|block| match block {
            NativeBlock::Gallery { items } => Some(
                items
                    .iter()
                    .filter(|item| item.selected)
                    .map(|item| item.id.clone())
                    .collect(),
            ),
            _ => None,
        })
        .unwrap_or_default()
}

/// The placeholder of the `inputs` item with `id` anywhere in the screen.
pub fn native_input_placeholder(screen: &NativeScreen, id: &str) -> Option<String> {
    let mut blocks = Vec::new();
    walk_native_blocks(&screen.blocks, &mut blocks);
    blocks.into_iter().find_map(|block| match block {
        NativeBlock::Inputs { items } => items
            .iter()
            .find(|item| item.id == id)
            .and_then(|item| item.placeholder.clone()),
        _ => None,
    })
}
