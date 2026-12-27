//! Integration tests for the real native ABI loader.
//!
//! The test compiles the repository's test-only native fixture cdylib once
//! with the local `rustc` into a scratch directory, then drives it through the
//! public `NativeSession` API. It covers the actual `libloading` loader, C ABI
//! call/free path, ABI version check, private cache staging, response
//! validation and error modes; no network or real user files are involved.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command as StdCommand;
use std::sync::OnceLock;
use warp_station_core::plugin::{
    NativeActionValue, NativeBlock, NativeEffect, NativeLaunch, NativeSession, NativeSeverity,
};

fn fixture_source() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/native_plugin/src/lib.rs")
}

/// Compile the test-only fixture cdylib for the host platform. Version 1 is
/// the repository fixture as-is; version 2 is the same source with its exported
/// ABI constant changed to exercise the host's version rejection.
fn compile_fixture(abi_version: u32) -> PathBuf {
    let base = option_env!("CARGO_TARGET_TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("warp-station-core-tests"));
    let dir = base.join(format!(
        "native-plugin-fixture-{}-abi{abi_version}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).expect("create fixture build dir");
    let source_path = fixture_source();
    let source_text = fs::read_to_string(&source_path)
        .unwrap_or_else(|err| panic!("read fixture {}: {err}", source_path.display()));
    let source_text = if abi_version == 1 {
        source_text
    } else {
        let declaration = format!("const ABI_VERSION: u32 = {abi_version};");
        let replaced = source_text.replace("const ABI_VERSION: u32 = 1;", &declaration);
        assert!(
            replaced.contains(&declaration),
            "fixture source must declare ABI_VERSION"
        );
        replaced
    };
    let source = dir.join(format!("native_fixture_abi{abi_version}.rs"));
    fs::write(&source, source_text).expect("write fixture source");
    let library = dir.join(format!(
        "{}warp_native_fixture{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    ));
    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let output = StdCommand::new(rustc)
        .arg("--edition=2024")
        .arg("--crate-type=cdylib")
        .arg(&source)
        .arg("-o")
        .arg(&library)
        .output()
        .expect("run rustc to build the fixture cdylib");
    assert!(
        output.status.success(),
        "native fixture failed to compile:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        library.is_file(),
        "fixture library missing at {}",
        library.display()
    );
    library
}

fn fixture_library(abi_version: u32) -> &'static Path {
    static ABI_ONE: OnceLock<PathBuf> = OnceLock::new();
    static ABI_TWO: OnceLock<PathBuf> = OnceLock::new();
    match abi_version {
        1 => ABI_ONE.get_or_init(|| compile_fixture(1)),
        2 => ABI_TWO.get_or_init(|| compile_fixture(2)),
        other => panic!("unsupported test ABI {other}"),
    }
}

struct Harness {
    _dir: tempfile::TempDir,
    library: PathBuf,
    data_dir: PathBuf,
    cache_root: PathBuf,
    launch: NativeLaunch,
}

impl Harness {
    fn new(plugin_id: &str, abi_version: u32) -> Self {
        let dir = tempfile::tempdir().expect("scratch dir");
        let package_dir = dir.path().join("plugins").join(plugin_id);
        let file_name = format!(
            "{}warp_native_fixture{}",
            std::env::consts::DLL_PREFIX,
            std::env::consts::DLL_SUFFIX
        );
        let library = package_dir.join("lib").join(&file_name);
        fs::create_dir_all(library.parent().expect("library parent")).expect("create lib dir");
        fs::copy(fixture_library(abi_version), &library).expect("install fixture library");
        let data_dir = dir.path().join("plugin-data").join(plugin_id);
        let cache_root = dir.path().join("plugin-cache");
        let launch = NativeLaunch::new(plugin_id, &library, &package_dir, &data_dir, &cache_root);
        Self {
            _dir: dir,
            library,
            data_dir,
            cache_root,
            launch,
        }
    }

    fn session(&self) -> NativeSession {
        let session = NativeSession::new(self.launch.clone()).expect("spawn native session");
        assert_eq!(session.plugin_id(), self.launch.plugin_id);
        session
    }
}

fn find_display(blocks: &[NativeBlock], label: &str) -> Option<String> {
    for block in blocks {
        match block {
            NativeBlock::Display {
                label: Some(found),
                value,
            } if found == label => return Some(value.clone()),
            NativeBlock::Section { blocks, .. } => {
                if let Some(value) = find_display(blocks, label) {
                    return Some(value);
                }
            }
            _ => {}
        }
    }
    None
}

fn find_switch(blocks: &[NativeBlock], id: &str) -> Option<bool> {
    for block in blocks {
        match block {
            NativeBlock::Switches { items } => {
                if let Some(item) = items.iter().find(|item| item.id == id) {
                    return Some(item.value);
                }
            }
            NativeBlock::Section { blocks, .. } => {
                if let Some(value) = find_switch(blocks, id) {
                    return Some(value);
                }
            }
            _ => {}
        }
    }
    None
}

#[tokio::test]
async fn the_real_native_fixture_runs_the_abi_lifecycle() {
    let harness = Harness::new("fixture", 1);
    let session = harness.session();

    let init_effects = session.init().await.expect("init");
    assert!(init_effects.is_empty());
    let cache_dir = harness.cache_root.join("fixture");
    assert!(
        cache_dir.is_dir(),
        "the loaded copy is staged under plugin-cache/<id>"
    );
    let staged: Vec<PathBuf> = fs::read_dir(&cache_dir)
        .expect("read cache dir")
        .map(|entry| entry.expect("cache entry").path())
        .collect();
    assert_eq!(staged.len(), 1, "{staged:?}");
    assert!(
        staged[0]
            .join(format!(
                "{}warp_native_fixture{}",
                std::env::consts::DLL_PREFIX,
                std::env::consts::DLL_SUFFIX
            ))
            .is_file(),
        "the staged directory holds the copied library"
    );
    assert!(
        harness.data_dir.is_dir(),
        "init creates the plugin data directory"
    );

    // The installed package stays replaceable while the cache copy is mapped.
    fs::remove_file(&harness.library).expect("remove installed library while loaded");

    let ui = session.ui().await.expect("ui");
    assert!(matches!(ui.screen.blocks[0], NativeBlock::Markdown { .. }));
    assert_eq!(
        find_display(&ui.screen.blocks, "Count").as_deref(),
        Some("0")
    );
    assert!(ui.effects.is_empty());

    let updated = session
        .invoke("increment", NativeActionValue::Null, 1_790_000_000_000)
        .await
        .expect("increment");
    assert_eq!(
        find_display(&updated.screen.blocks, "Count").as_deref(),
        Some("1")
    );

    let updated = session
        .invoke("count", NativeActionValue::Number(7.0), 1_790_000_000_001)
        .await
        .expect("set count");
    assert_eq!(
        find_display(&updated.screen.blocks, "Count").as_deref(),
        Some("7")
    );

    let updated = session
        .invoke("enabled", NativeActionValue::Bool(true), 1_790_000_000_002)
        .await
        .expect("enable switch");
    assert_eq!(find_switch(&updated.screen.blocks, "enabled"), Some(true));

    let notified = session
        .invoke("notify", NativeActionValue::Null, 1_790_000_000_003)
        .await
        .expect("notify");
    assert_eq!(
        notified.effects,
        vec![NativeEffect::Notify {
            summary: "Fixture notice".into(),
            body: "Fixture body".into(),
            severity: NativeSeverity::Info,
        }]
    );

    let alerted = session
        .invoke("alert", NativeActionValue::Null, 1_790_000_000_004)
        .await
        .expect("alert");
    assert_eq!(alerted.effects, vec![NativeEffect::Alert {}]);

    let shutdown_effects = session.shutdown().await.expect("shutdown");
    assert!(shutdown_effects.is_empty());
    assert!(!cache_dir.exists(), "the cache copy is removed on shutdown");
}

#[tokio::test]
async fn the_real_native_fixture_emits_tick_effects_once() {
    let harness = Harness::new("fixture-tick-effects", 1);
    let session = harness.session();
    session.init().await.expect("init");

    let first = session.tick(1).await.expect("first tick");
    assert_eq!(
        first.effects,
        vec![
            NativeEffect::Notify {
                summary: "Fixture notice".into(),
                body: "Fixture body".into(),
                severity: NativeSeverity::Info,
            },
            NativeEffect::Alert {},
        ]
    );
    let second = session.tick(2).await.expect("second tick");
    assert!(second.effects.is_empty());
    session.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn the_real_native_fixture_error_modes_stop_the_session() {
    let cases = [
        ("fixture-init-error", "fixture init failed", true),
        ("fixture-bad-json", "invalid JSON", false),
        ("fixture-error", "fixture error", false),
        ("fixture-unknown-effect", "invalid JSON", false),
        ("fixture-oversize", "byte limit", false),
    ];
    for (plugin_id, needle, fails_init) in cases {
        let harness = Harness::new(plugin_id, 1);
        let session = harness.session();
        let err = if fails_init {
            session.init().await.expect_err("init error")
        } else {
            session.init().await.expect("init");
            session.ui().await.expect_err("screen error")
        };
        assert!(
            err.message().contains(needle),
            "{plugin_id}: expected {needle:?} in {err}"
        );
        assert!(session.is_stopped(), "{plugin_id} must stop after failure");
        let err = session.ui().await.expect_err("stopped session rejects ui");
        assert!(err.message().contains("stopped"), "{plugin_id}: {err}");
        session.shutdown().await.expect("shutdown after failure");
        assert!(
            !harness.cache_root.join(plugin_id).exists(),
            "{plugin_id} left its cache copy behind"
        );
    }
}

#[tokio::test]
async fn the_real_loader_rejects_an_unsupported_exported_abi_version() {
    let harness = Harness::new("fixture", 2);
    let session = harness.session();

    let err = session.init().await.expect_err("ABI mismatch");
    assert!(err.message().contains("ABI version 2"), "{err}");
    assert!(err.message().contains("expected 1"), "{err}");
    assert!(session.is_stopped());
    assert!(
        !harness.cache_root.join("fixture").exists(),
        "no cache copy remains after ABI rejection"
    );
    session
        .shutdown()
        .await
        .expect("shutdown after ABI rejection");
}

#[tokio::test]
async fn a_second_session_stages_a_fresh_copy_and_continues_cleanly() {
    let harness = Harness::new("fixture", 1);
    let first = harness.session();
    first.init().await.expect("first init");
    let first_ui = first.ui().await.expect("first ui");
    assert_eq!(
        find_display(&first_ui.screen.blocks, "Count").as_deref(),
        Some("0")
    );
    first.shutdown().await.expect("first shutdown");
    assert!(!harness.cache_root.join("fixture").exists());

    let second = harness.session();
    second.init().await.expect("second init");
    let _ = second.ui().await.expect("second ui");
    second.shutdown().await.expect("second shutdown");
    assert!(!harness.cache_root.join("fixture").exists());
}

#[tokio::test]
async fn a_slow_fixture_response_still_completes_and_unloads() {
    let harness = Harness::new("fixture-slow", 1);
    let session = harness.session();
    session.init().await.expect("init");
    let other = tokio::spawn(async { 7_u32 });
    let ui = session.ui().await.expect("slow ui");
    assert!(!ui.screen.blocks.is_empty());
    assert_eq!(other.await.expect("spawned task"), 7);
    session.shutdown().await.expect("shutdown");
}
