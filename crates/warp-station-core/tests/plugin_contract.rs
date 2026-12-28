//! Contract tests for the headless plugin manifest and declarative view API.

use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use warp_station_core::plugin::{
    FIRST_PARTY_PLUGIN_IDS, PackageId, PluginAction, PluginActionKind, PluginBlock, PluginListItem,
    PluginManifest, PluginRuntimeKind, PluginSurface, PluginTone, PluginView,
    is_reserved_plugin_id,
};

fn test_platform() -> &'static str {
    if cfg!(target_os = "windows") {
        "windows"
    } else {
        "linux"
    }
}

fn other_platform() -> &'static str {
    if cfg!(target_os = "windows") {
        "linux"
    } else {
        "windows"
    }
}

fn package_id(text: &str) -> PackageId {
    PackageId::parse(text).expect("canonical package id")
}

fn executable_map(platform: &str, path: &str) -> Value {
    let mut map = serde_json::Map::new();
    map.insert(platform.to_string(), Value::String(path.to_string()));
    Value::Object(map)
}

fn valid_manifest(path: &str) -> Value {
    json!({
        "schema_version": 1,
        "id": "example-plugin",
        "name": "Example Plugin",
        "description": "An example plugin",
        "version": "1.2.3",
        "executable": executable_map(test_platform(), path),
        "window": false
    })
}

fn manifest_without_executable() -> Value {
    let mut raw = valid_manifest("bin/example");
    raw.as_object_mut().expect("object").remove("executable");
    raw
}

fn app_backed_manifest(requires: &[&str]) -> Value {
    let mut raw = manifest_without_executable();
    raw["requires"] = json!(requires);
    raw
}

fn write_package(dir: &Path, manifest: &Value) {
    fs::create_dir_all(dir).expect("create package directory");
    fs::write(
        dir.join("plugin.json"),
        serde_json::to_string_pretty(manifest).expect("serialize manifest"),
    )
    .expect("write manifest");
}

fn write_executable(path: &Path, executable: bool) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create executable parent");
    }
    fs::write(path, "#!/bin/sh\nexit 0\n").expect("write executable");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        if executable {
            let mut permissions = fs::metadata(path)
                .expect("executable metadata")
                .permissions();
            permissions.set_mode(0o755);
            fs::set_permissions(path, permissions).expect("make executable");
        }
    }
    #[cfg(not(unix))]
    let _ = executable;
}

#[test]
fn plugin_manifest_parses_metadata_and_ignores_unknown_fields() {
    let mut raw = valid_manifest("bin/example");
    raw["name"] = json!("  Example Plugin  ");
    raw["description"] = json!("  Does example things  ");
    raw["window"] = json!(true);
    raw["future_field"] = json!({"ignored": true});

    let manifest = PluginManifest::parse(&raw.to_string()).expect("valid manifest");

    assert_eq!(manifest.schema_version, 1);
    assert_eq!(manifest.id, "example-plugin");
    assert_eq!(manifest.name, "Example Plugin");
    assert_eq!(manifest.description, "Does example things");
    assert_eq!(manifest.version, "1.2.3");
    assert_eq!(
        manifest.executable.get(test_platform()).map(String::as_str),
        Some("bin/example")
    );
    assert!(manifest.requires.is_empty());
    assert!(manifest.window);
}

#[test]
fn plugin_manifest_defaults_description_and_window() {
    let mut raw = valid_manifest("bin/example");
    raw.as_object_mut().expect("object").remove("description");
    raw.as_object_mut().expect("object").remove("window");

    let manifest = PluginManifest::parse(&raw.to_string()).expect("valid manifest");

    assert_eq!(manifest.description, "");
    assert!(manifest.requires.is_empty());
    assert!(!manifest.window);
}

#[test]
fn plugin_manifest_accepts_slug_ids() {
    for id in ["a", "a1", "example-plugin", "example-2"] {
        let mut raw = valid_manifest("bin/example");
        raw["id"] = json!(id);
        let manifest = PluginManifest::parse(&raw.to_string()).expect("valid id");
        assert_eq!(manifest.id, id);
    }
}

#[test]
fn plugin_manifest_requires_schema_version_one() {
    for schema in [json!(0), json!(2)] {
        let mut raw = valid_manifest("bin/example");
        raw["schema_version"] = schema;
        let err = PluginManifest::parse(&raw.to_string()).expect_err("unsupported schema");
        assert!(err.to_string().contains("schema_version"), "{err}");
    }

    let mut raw = valid_manifest("bin/example");
    raw.as_object_mut()
        .expect("object")
        .remove("schema_version");
    let err = PluginManifest::parse(&raw.to_string()).expect_err("missing schema");
    assert!(err.to_string().contains("schema_version"), "{err}");
}

#[test]
fn plugin_manifest_rejects_invalid_ids() {
    let long = "a".repeat(41);
    for id in [
        "",
        "Example",
        "example_plugin",
        "-example",
        "example-",
        "example--plugin",
        long.as_str(),
    ] {
        let mut raw = valid_manifest("bin/example");
        raw["id"] = json!(id);
        let err = PluginManifest::parse(&raw.to_string()).expect_err("invalid id");
        assert!(err.to_string().contains("plugin id"), "id {id:?}: {err}");
    }
}

#[test]
fn plugin_manifest_requires_an_executable_for_the_current_platform() {
    let mut raw = valid_manifest("bin/example");
    raw["executable"] = executable_map(other_platform(), "bin/example");
    let err = PluginManifest::parse(&raw.to_string()).expect_err("missing platform");
    let message = err.to_string();
    assert!(message.contains(test_platform()), "{message}");
    assert!(message.contains("executable"), "{message}");

    let mut raw = valid_manifest("bin/example");
    raw["executable"] = json!({});
    let err = PluginManifest::parse(&raw.to_string()).expect_err("empty executable map");
    assert!(err.to_string().contains("executable"), "{err}");

    let mut raw = valid_manifest("bin/example");
    raw["executable"] = executable_map(other_platform(), "bin/example");
    raw["requires"] = json!(["app:warp-pomodoro"]);
    let err = PluginManifest::parse(&raw.to_string()).expect_err("missing platform with requires");
    let message = err.to_string();
    assert!(message.contains(test_platform()), "{message}");
    assert!(message.contains("executable"), "{message}");
}

#[test]
fn plugin_manifest_rejects_executable_paths_outside_the_package() {
    for path in [
        "",
        "   ",
        "/bin/sh",
        "../escape",
        "bin/../../escape",
        "bin\\..\\escape",
        "C:\\tool.exe",
        "\\\\server\\share\\tool.exe",
    ] {
        let raw = valid_manifest(path);
        let err = PluginManifest::parse(&raw.to_string()).expect_err("unsafe path");
        assert!(
            err.to_string().contains("executable"),
            "path {path:?}: {err}"
        );
    }
}

#[test]
fn plugin_manifest_loads_the_packages_executable() {
    let dir = tempfile::tempdir().expect("temp dir");
    let package = dir.path().join("example");
    write_package(&package, &valid_manifest("bin/example"));
    write_executable(&package.join("bin/example"), true);

    let manifest = PluginManifest::from_package(&package).expect("package manifest");
    let executable = manifest
        .executable_path(&package)
        .expect("resolved executable");
    let root = package.canonicalize().expect("canonical package root");

    assert!(executable.is_absolute(), "{executable:?}");
    assert!(executable.starts_with(&root), "{executable:?}");
    assert!(
        executable.ends_with(Path::new("bin/example")),
        "{executable:?}"
    );
}

#[test]
fn plugin_manifest_reports_a_missing_package_manifest() {
    let dir = tempfile::tempdir().expect("temp dir");
    let package = dir.path().join("example");
    fs::create_dir_all(&package).expect("package dir");

    let err = PluginManifest::from_package(&package).expect_err("missing manifest");
    assert!(err.to_string().contains("plugin.json"), "{err}");
}

#[test]
fn plugin_manifest_requires_the_executable_file_to_exist() {
    let dir = tempfile::tempdir().expect("temp dir");
    let package = dir.path().join("example");
    write_package(&package, &valid_manifest("bin/example"));

    let err = PluginManifest::from_package(&package).expect_err("missing executable");
    assert!(err.to_string().contains("executable"), "{err}");

    let dir = tempfile::tempdir().expect("temp dir");
    let package = dir.path().join("example-with-requires");
    let mut raw = valid_manifest("bin/example");
    raw["requires"] = json!(["app:warp-pomodoro"]);
    write_package(&package, &raw);

    let err = PluginManifest::from_package(&package).expect_err("missing declared executable");
    assert!(err.to_string().contains("executable"), "{err}");
}

#[cfg(unix)]
#[test]
fn plugin_manifest_rejects_a_non_executable_file_on_unix() {
    let dir = tempfile::tempdir().expect("temp dir");
    let package = dir.path().join("example");
    write_package(&package, &valid_manifest("bin/example"));
    write_executable(&package.join("bin/example"), false);

    let err = PluginManifest::from_package(&package).expect_err("non executable");
    assert!(err.to_string().contains("executable"), "{err}");
}

#[cfg(unix)]
#[test]
fn plugin_manifest_rejects_an_executable_symlink_outside_the_package() {
    use std::os::unix::fs::symlink;

    let dir = tempfile::tempdir().expect("temp dir");
    let package = dir.path().join("example");
    write_package(&package, &valid_manifest("bin/example"));
    fs::create_dir_all(package.join("bin")).expect("bin dir");
    let outside = dir.path().join("outside.sh");
    write_executable(&outside, true);
    symlink(&outside, package.join("bin/example")).expect("symlink");

    let err = PluginManifest::from_package(&package).expect_err("escaping symlink");
    assert!(err.to_string().contains("outside the package"), "{err}");
}

#[test]
fn plugin_manifest_accepts_an_app_backed_manifest_without_an_executable() {
    let raw = app_backed_manifest(&["app:warp-pomodoro"]);

    let manifest = PluginManifest::parse(&raw.to_string()).expect("app-backed manifest");

    assert_eq!(manifest.id, "example-plugin");
    assert!(manifest.executable.is_empty());
    assert_eq!(manifest.requires, vec![package_id("app:warp-pomodoro")]);
}

#[test]
fn plugin_manifest_accepts_the_first_party_pomodoro_package_manifest() {
    let raw = json!({
        "schema_version": 1,
        "id": "pomodoro",
        "name": "Pomodoro",
        "description": "Focus timer",
        "version": "1.0.0",
        "requires": ["app:warp-pomodoro"],
        "window": true
    });

    let manifest = PluginManifest::parse(&raw.to_string()).expect("first-party pomodoro manifest");

    assert_eq!(manifest.id, "pomodoro");
    assert_eq!(manifest.name, "Pomodoro");
    assert_eq!(manifest.description, "Focus timer");
    assert_eq!(manifest.version, "1.0.0");
    assert!(manifest.executable.is_empty());
    assert_eq!(manifest.requires, vec![package_id("app:warp-pomodoro")]);
    assert!(manifest.window);

    let dir = tempfile::tempdir().expect("temp dir");
    let package = dir.path().join("pomodoro");
    write_package(&package, &raw);
    let loaded = PluginManifest::from_package(&package).expect("first-party pomodoro package");
    assert_eq!(loaded, manifest);
}

#[test]
fn plugin_manifest_requires_executable_or_nonempty_requires() {
    let raw = manifest_without_executable();
    let err = PluginManifest::parse(&raw.to_string()).expect_err("missing executable and requires");
    let message = err.to_string();
    assert!(message.contains("executable"), "{message}");
    assert!(message.contains("requires"), "{message}");

    let mut raw = manifest_without_executable();
    raw["requires"] = json!([]);
    let err =
        PluginManifest::parse(&raw.to_string()).expect_err("missing executable, empty requires");
    let message = err.to_string();
    assert!(message.contains("executable"), "{message}");
    assert!(message.contains("requires"), "{message}");
}

#[test]
fn plugin_manifest_rejects_invalid_requirement_ids() {
    let long = format!("app:{}", "a".repeat(41));
    for id in [
        "",
        " ",
        "app:",
        "app:warp-pomodoro ",
        "warp-pomodoro",
        "app:warp_notes",
        "app:Warp-Notes",
        "app:-warp",
        "app:warp-",
        "app:warp--notes",
        "other:warp-pomodoro",
        "app:one:two",
        "App:warp-pomodoro",
        long.as_str(),
    ] {
        let mut raw = app_backed_manifest(&["app:warp-pomodoro"]);
        raw["requires"] = json!([id]);
        let err = PluginManifest::parse(&raw.to_string()).expect_err("invalid requirement");
        let message = err.to_string();
        assert!(message.contains("requires"), "id {id:?}: {message}");
        assert!(message.contains("package id"), "id {id:?}: {message}");
        assert!(message.contains(id), "id {id:?}: {message}");
    }
}

#[test]
fn plugin_manifest_rejects_malformed_requires_shapes() {
    for requires in [
        json!("app:warp-pomodoro"),
        json!({"app": "warp-pomodoro"}),
        json!([1]),
    ] {
        let mut raw = manifest_without_executable();
        raw["requires"] = requires;
        let err = PluginManifest::parse(&raw.to_string()).expect_err("malformed requires");
        assert!(err.to_string().contains("invalid plugin.json"), "{err}");
    }
}

#[test]
fn plugin_manifest_rejects_duplicate_requirements() {
    let raw = app_backed_manifest(&["app:warp-pomodoro", "plugin:pomodoro", "app:warp-pomodoro"]);

    let err = PluginManifest::parse(&raw.to_string()).expect_err("duplicate requirement");

    let message = err.to_string();
    assert!(message.contains("requires"), "{message}");
    assert!(message.contains("more than once"), "{message}");
    assert!(message.contains("app:warp-pomodoro"), "{message}");
}

#[test]
fn plugin_manifest_rejects_a_self_requirement() {
    let raw = app_backed_manifest(&["app:warp-pomodoro", "plugin:example-plugin"]);
    let err = PluginManifest::parse(&raw.to_string()).expect_err("self requirement");
    let message = err.to_string();
    assert!(message.contains("requires"), "{message}");
    assert!(message.contains("itself"), "{message}");
    assert!(message.contains("plugin:example-plugin"), "{message}");

    let mut raw = valid_manifest("bin/example");
    raw["requires"] = json!(["plugin:example-plugin"]);
    let err =
        PluginManifest::parse(&raw.to_string()).expect_err("self requirement with executable");
    let message = err.to_string();
    assert!(message.contains("requires"), "{message}");
    assert!(message.contains("itself"), "{message}");
}

#[test]
fn plugin_manifest_accepts_plugin_pomodoro_as_a_requirement() {
    let raw = app_backed_manifest(&["app:warp-pomodoro", "plugin:pomodoro"]);
    let manifest = PluginManifest::parse(&raw.to_string()).expect("plugin:pomodoro requirement");
    assert_eq!(
        manifest.requires,
        vec![
            package_id("app:warp-pomodoro"),
            package_id("plugin:pomodoro")
        ]
    );
}

#[test]
fn plugin_manifest_rejects_pomodoro_for_local_install() {
    let mut reserved = app_backed_manifest(&["app:warp-pomodoro"]);
    reserved["id"] = json!("pomodoro");
    let manifest =
        PluginManifest::parse(&reserved.to_string()).expect("reserved id parses generally");

    let err = manifest
        .validate_local_install()
        .expect_err("local install must reject the reserved id");
    assert_eq!(
        err.to_string(),
        "plugin id 'pomodoro' is reserved for a built-in plugin"
    );

    let dir = tempfile::tempdir().expect("temp dir");
    let package = dir.path().join("pomodoro");
    write_package(&package, &reserved);
    let loaded =
        PluginManifest::from_package(&package).expect("first-party style package loads generally");
    let err = loaded
        .validate_local_install()
        .expect_err("local install must reject a reserved package id");
    assert_eq!(
        err.to_string(),
        "plugin id 'pomodoro' is reserved for a built-in plugin"
    );

    let raw = app_backed_manifest(&["app:warp-pomodoro"]);
    let local = PluginManifest::parse(&raw.to_string()).expect("local manifest");
    local
        .validate_local_install()
        .expect("non-reserved local manifest");
}

#[test]
fn plugin_manifest_accepts_requires_alongside_an_executable() {
    let mut raw = valid_manifest("bin/example");
    raw["requires"] = json!(["app:warp-pomodoro", "plugin:pomodoro"]);

    let manifest = PluginManifest::parse(&raw.to_string()).expect("both fields");

    assert_eq!(
        manifest.executable.get(test_platform()).map(String::as_str),
        Some("bin/example")
    );
    assert_eq!(
        manifest.requires,
        vec![
            package_id("app:warp-pomodoro"),
            package_id("plugin:pomodoro")
        ]
    );
}

#[test]
fn plugin_manifest_accepts_empty_requires_with_an_executable() {
    let mut raw = valid_manifest("bin/example");
    raw["requires"] = json!([]);

    let manifest = PluginManifest::parse(&raw.to_string()).expect("empty requires");

    assert_eq!(manifest.id, "example-plugin");
    assert!(manifest.requires.is_empty());
}

#[test]
fn plugin_manifest_loads_an_app_backed_package_without_an_executable() {
    let dir = tempfile::tempdir().expect("temp dir");
    let package = dir.path().join("example");
    write_package(&package, &app_backed_manifest(&["app:warp-pomodoro"]));

    let manifest = PluginManifest::from_package(&package).expect("app-backed package");

    assert_eq!(manifest.id, "example-plugin");
    assert!(manifest.executable.is_empty());
    assert_eq!(manifest.requires, vec![package_id("app:warp-pomodoro")]);
    let err = manifest
        .executable_path(&package)
        .expect_err("app-backed manifest has no executable");
    assert!(err.to_string().contains("executable"), "{err}");
}

#[test]
fn plugin_view_parses_the_v1_blocks_and_defaults() {
    let raw = json!({
        "blocks": [
            {"type": "markdown", "text": "# Hello"},
            {"type": "list", "items": [
                {
                    "title": "First",
                    "subtitle": "one",
                    "badge": "new",
                    "tone": "warning",
                    "action": "open"
                },
                {"title": "Second"}
            ]},
            {"type": "status", "label": "Running"},
            {"type": "status", "label": "Stopped", "tone": "danger"},
            {"type": "actions", "items": [
                {"id": "start", "label": "Start", "kind": "primary"},
                {"id": "stop", "label": "Stop", "disabled": true}
            ]}
        ]
    });

    let view = PluginView::parse(&raw.to_string()).expect("valid view");

    assert_eq!(
        view,
        PluginView {
            blocks: vec![
                PluginBlock::Markdown {
                    text: "# Hello".into()
                },
                PluginBlock::List {
                    items: vec![
                        PluginListItem {
                            title: "First".into(),
                            subtitle: Some("one".into()),
                            badge: Some("new".into()),
                            tone: PluginTone::Warning,
                            action: Some("open".into()),
                        },
                        PluginListItem {
                            title: "Second".into(),
                            subtitle: None,
                            badge: None,
                            tone: PluginTone::Neutral,
                            action: None,
                        },
                    ],
                },
                PluginBlock::Status {
                    label: "Running".into(),
                    tone: PluginTone::Neutral,
                },
                PluginBlock::Status {
                    label: "Stopped".into(),
                    tone: PluginTone::Danger,
                },
                PluginBlock::Actions {
                    items: vec![
                        PluginAction {
                            id: "start".into(),
                            label: "Start".into(),
                            kind: PluginActionKind::Primary,
                            disabled: false,
                        },
                        PluginAction {
                            id: "stop".into(),
                            label: "Stop".into(),
                            kind: PluginActionKind::Secondary,
                            disabled: true,
                        },
                    ],
                },
            ],
        }
    );

    let empty = PluginView::parse(r#"{"blocks":[]}"#).expect("empty view");
    assert!(empty.blocks.is_empty());
}

#[test]
fn plugin_view_rejects_unknown_blocks_and_missing_fields() {
    let invalid = [
        json!({"blocks": [{"type": "chart"}]}),
        json!({"blocks": [{"type": "markdown"}]}),
        json!({"blocks": [{"type": "list"}]}),
        json!({"blocks": [{"type": "list", "items": [{"subtitle": "missing title"}]}]}),
        json!({"blocks": [{"type": "status"}]}),
        json!({"blocks": [{"type": "actions"}]}),
        json!({"blocks": [{"type": "actions", "items": [{"id": "start"}]}]}),
        json!({"blocks": [{"type": "actions", "items": [{"label": "Start"}]}]}),
        json!({"blocks": [{"type": "status", "label": "x", "tone": "loud"}]}),
        json!({"blocks": [{"type": "actions", "items": [{"id": "x", "label": "X", "kind": "ghost"}]}]}),
        json!({"blocks": [], "extra": true}),
        json!({"blocks": [{"type": "markdown", "text": "x", "extra": 1}]}),
        json!({"blocks": [{"type": "status", "label": "x", "extra": 1}]}),
        json!({"blocks": [{"type": "list", "items": [{"title": "Row", "extra": true}]}]}),
        json!({"blocks": [{"type": "actions", "items": [{"id": "x", "label": "X", "extra": true}]}]}),
        json!({}),
        json!({"blocks": "not-an-array"}),
    ];

    for raw in invalid {
        let err = PluginView::parse(&raw.to_string()).expect_err("invalid view");
        assert!(
            err.to_string().contains("invalid plugin view"),
            "{raw}: {err}"
        );
    }

    assert!(PluginView::parse("{not json").is_err());
}

#[test]
fn plugin_view_rejects_empty_action_ids() {
    let empty_button = json!({
        "blocks": [{"type": "actions", "items": [{"id": "   ", "label": "Start"}]}]
    });
    let err = PluginView::parse(&empty_button.to_string()).expect_err("empty action id");
    assert!(err.to_string().contains("action id"), "{err}");

    let empty_list_action = json!({
        "blocks": [{"type": "list", "items": [{"title": "Row", "action": "  "}]}]
    });
    let err = PluginView::parse(&empty_list_action.to_string()).expect_err("empty list action");
    assert!(err.to_string().contains("list item action"), "{err}");
}

fn library_map(platform: &str, path: &str) -> Value {
    executable_map(platform, path)
}

fn library_path() -> &'static str {
    if cfg!(target_os = "windows") {
        "lib/pomodoro.dll"
    } else {
        "lib/libpomodoro.so"
    }
}

fn native_manifest() -> Value {
    json!({
        "schema_version": 1,
        "id": "example-plugin",
        "name": "Example Plugin",
        "description": "A native plugin",
        "version": "2.0.0",
        "library": {
            "linux": "lib/libpomodoro.so",
            "windows": "lib/pomodoro.dll"
        },
        "abi_version": 1
    })
}

fn write_library(dir: &Path, relative: &str) {
    let path = dir.join(relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create library parent");
    }
    fs::write(path, b"native library bytes").expect("write library");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mut permissions = fs::metadata(dir.join(relative))
            .expect("library metadata")
            .permissions();
        permissions.set_mode(0o644);
        fs::set_permissions(dir.join(relative), permissions).expect("clear execute bits");
    }
}

#[test]
fn plugin_manifest_accepts_a_native_library_manifest_without_requires() {
    let mut raw = native_manifest();
    raw["future_field"] = json!({"ignored": true});

    let manifest = PluginManifest::parse(&raw.to_string()).expect("native manifest");

    assert_eq!(manifest.id, "example-plugin");
    assert_eq!(manifest.version, "2.0.0");
    assert_eq!(manifest.runtime_kind(), PluginRuntimeKind::NativeLibrary);
    assert!(manifest.executable.is_empty());
    assert_eq!(
        manifest.library.get(test_platform()).map(String::as_str),
        Some(library_path())
    );
    assert_eq!(manifest.abi_version, Some(1));
    assert!(manifest.requires.is_empty());
    assert!(!manifest.window);

    let mut with_requires = native_manifest();
    with_requires["requires"] = json!(["plugin:base"]);
    let manifest = PluginManifest::parse(&with_requires.to_string()).expect("native with requires");
    assert_eq!(manifest.requires, vec![package_id("plugin:base")]);
    assert_eq!(manifest.runtime_kind(), PluginRuntimeKind::NativeLibrary);
}

#[test]
fn plugin_manifest_runtime_kinds_are_mutually_exclusive() {
    let mut both = valid_manifest("bin/example");
    both["library"] = json!({"linux": "lib/libpomodoro.so", "windows": "lib/pomodoro.dll"});
    both["abi_version"] = json!(1);
    let err = PluginManifest::parse(&both.to_string()).expect_err("both runtime sources");
    assert!(err.to_string().contains("executable"), "{err}");
    assert!(err.to_string().contains("library"), "{err}");

    let mut executable_with_abi = valid_manifest("bin/example");
    executable_with_abi["abi_version"] = json!(1);
    let err = PluginManifest::parse(&executable_with_abi.to_string()).expect_err("executable abi");
    assert!(err.to_string().contains("abi_version"), "{err}");
    assert!(err.to_string().contains("library"), "{err}");

    let mut app_backed_with_abi = app_backed_manifest(&["app:warp-pomodoro"]);
    app_backed_with_abi["abi_version"] = json!(1);
    let err = PluginManifest::parse(&app_backed_with_abi.to_string()).expect_err("app-backed abi");
    assert!(err.to_string().contains("abi_version"), "{err}");
    assert!(err.to_string().contains("library"), "{err}");

    let executable = PluginManifest::parse(&valid_manifest("bin/example").to_string())
        .expect("executable manifest");
    assert_eq!(executable.runtime_kind(), PluginRuntimeKind::Executable);
    assert!(executable.library.is_empty());
    assert_eq!(executable.abi_version, None);

    let app_backed =
        PluginManifest::parse(&app_backed_manifest(&["app:warp-pomodoro"]).to_string())
            .expect("app-backed manifest");
    assert_eq!(app_backed.runtime_kind(), PluginRuntimeKind::AppBacked);
    assert!(app_backed.executable.is_empty());
    assert!(app_backed.library.is_empty());
    assert_eq!(app_backed.abi_version, None);
}

#[test]
fn plugin_manifest_requires_and_checks_the_native_abi_version() {
    let mut missing = native_manifest();
    missing
        .as_object_mut()
        .expect("object")
        .remove("abi_version");
    let err = PluginManifest::parse(&missing.to_string()).expect_err("missing abi_version");
    assert!(err.to_string().contains("abi_version"), "{err}");
    assert!(err.to_string().contains("library"), "{err}");

    for version in [json!(0), json!(2), json!(99)] {
        let mut raw = native_manifest();
        raw["abi_version"] = version.clone();
        let err = PluginManifest::parse(&raw.to_string()).expect_err("unsupported abi_version");
        assert!(err.to_string().contains("abi_version"), "{version}: {err}");
        assert!(err.to_string().contains("expected 1"), "{version}: {err}");
    }

    for abi in [json!("1"), json!(1.0), json!(true)] {
        let mut raw = native_manifest();
        raw["abi_version"] = abi;
        let err = PluginManifest::parse(&raw.to_string()).expect_err("malformed abi_version");
        assert!(err.to_string().contains("invalid plugin.json"), "{err}");
    }
}

#[test]
fn plugin_manifest_rejects_window_true_for_a_native_library() {
    let mut raw = native_manifest();
    raw["window"] = json!(true);
    let err = PluginManifest::parse(&raw.to_string()).expect_err("native window");
    assert!(err.to_string().contains("window"), "{err}");
    assert!(err.to_string().contains("library"), "{err}");

    let mut raw = native_manifest();
    raw["window"] = json!(false);
    PluginManifest::parse(&raw.to_string()).expect("window false is accepted");
}

#[test]
fn plugin_manifest_validates_native_library_paths_and_platforms() {
    for path in [
        "",
        "   ",
        "/lib/libpomodoro.so",
        "../escape.so",
        "lib/../../escape.so",
        "lib\\..\\escape.dll",
        "C:\\pomodoro.dll",
        "\\\\server\\share\\pomodoro.dll",
    ] {
        let mut raw = native_manifest();
        raw["library"] = json!({ test_platform(): path });
        let err = PluginManifest::parse(&raw.to_string()).expect_err("unsafe library path");
        assert!(err.to_string().contains("library"), "path {path:?}: {err}");
    }

    let mut other = native_manifest();
    other["library"] = library_map(other_platform(), library_path());
    let err = PluginManifest::parse(&other.to_string()).expect_err("missing platform library");
    let message = err.to_string();
    assert!(message.contains(test_platform()), "{message}");
    assert!(message.contains("library"), "{message}");

    let mut empty = native_manifest();
    empty["library"] = json!({});
    let err = PluginManifest::parse(&empty.to_string()).expect_err("empty library map");
    assert!(err.to_string().contains("library"), "{err}");

    for library in [
        json!("lib/libpomodoro.so"),
        json!({"linux": 1}),
        json!(null),
    ] {
        let mut raw = native_manifest();
        raw["library"] = library;
        let err = PluginManifest::parse(&raw.to_string()).expect_err("malformed library");
        assert!(err.to_string().contains("invalid plugin.json"), "{err}");
    }
}

#[test]
fn plugin_manifest_loads_the_packages_native_library() {
    let dir = tempfile::tempdir().expect("temp dir");
    let package = dir.path().join("example");
    write_package(&package, &native_manifest());
    write_library(&package, library_path());

    let manifest = PluginManifest::from_package(&package).expect("native package manifest");
    let library = manifest.library_path(&package).expect("resolved library");
    let root = package.canonicalize().expect("canonical package root");

    assert!(library.is_absolute(), "{library:?}");
    assert!(library.starts_with(&root), "{library:?}");
    assert!(library.ends_with(Path::new(library_path())), "{library:?}");
    let err = manifest
        .executable_path(&package)
        .expect_err("native manifest has no executable");
    assert!(err.to_string().contains("executable"), "{err}");
}

#[test]
fn plugin_manifest_reports_a_missing_or_invalid_native_library() {
    let dir = tempfile::tempdir().expect("temp dir");
    let package = dir.path().join("example");
    write_package(&package, &native_manifest());
    let err = PluginManifest::from_package(&package).expect_err("missing library");
    assert!(err.to_string().contains("library"), "{err}");
    assert!(err.to_string().contains("missing"), "{err}");

    let dir = tempfile::tempdir().expect("temp dir");
    let package = dir.path().join("example");
    write_package(&package, &native_manifest());
    fs::create_dir_all(package.join(library_path())).expect("library directory");
    let err = PluginManifest::from_package(&package).expect_err("directory library");
    assert!(err.to_string().contains("library"), "{err}");
    assert!(err.to_string().contains("not a file"), "{err}");
}

#[cfg(unix)]
#[test]
fn plugin_manifest_rejects_a_native_library_symlink_outside_the_package() {
    use std::os::unix::fs::symlink;

    let dir = tempfile::tempdir().expect("temp dir");
    let package = dir.path().join("example");
    write_package(&package, &native_manifest());
    fs::create_dir_all(package.join("lib")).expect("lib dir");
    let outside = dir.path().join("outside.so");
    fs::write(&outside, b"outside").expect("write outside library");
    symlink(&outside, package.join(library_path())).expect("symlink");

    let err = PluginManifest::from_package(&package).expect_err("escaping library symlink");
    assert!(err.to_string().contains("outside the package"), "{err}");
}

#[test]
fn plugin_manifest_rejects_native_manifests_for_local_install() {
    let manifest = PluginManifest::parse(&native_manifest().to_string()).expect("native manifest");
    let err = manifest
        .validate_local_install()
        .expect_err("native local install");
    assert!(err.to_string().contains("native library"), "{err}");
    assert!(err.to_string().contains("suite packages"), "{err}");

    let dir = tempfile::tempdir().expect("temp dir");
    let package = dir.path().join("example");
    write_package(&package, &native_manifest());
    write_library(&package, library_path());
    let loaded = PluginManifest::from_package(&package).expect("installed native package");
    let err = loaded
        .validate_local_install()
        .expect_err("native local install from package");
    assert!(err.to_string().contains("native library"), "{err}");

    let process = PluginManifest::parse(&valid_manifest("bin/example").to_string())
        .expect("process manifest");
    process
        .validate_local_install()
        .expect("process plugins still add locally");
    let app_backed =
        PluginManifest::parse(&app_backed_manifest(&["app:warp-pomodoro"]).to_string())
            .expect("app-backed manifest");
    app_backed
        .validate_local_install()
        .expect("app-backed manifests still add locally unless reserved");
}

#[test]
fn plugin_manifest_surface_defaults_to_rail_and_accepts_tools() {
    let default = PluginManifest::parse(&valid_manifest("bin/example").to_string())
        .expect("default manifest");
    assert_eq!(default.surface, PluginSurface::Rail);

    let mut raw = valid_manifest("bin/example");
    raw["surface"] = json!("tools");
    let tools = PluginManifest::parse(&raw.to_string()).expect("tools surface");
    assert_eq!(tools.surface, PluginSurface::Tools);

    raw["surface"] = json!("rail");
    let rail = PluginManifest::parse(&raw.to_string()).expect("rail surface");
    assert_eq!(rail.surface, PluginSurface::Rail);
}

#[test]
fn plugin_manifest_rejects_an_unknown_surface() {
    let mut raw = valid_manifest("bin/example");
    raw["surface"] = json!("sidebar");
    let err = PluginManifest::parse(&raw.to_string()).expect_err("invalid surface");
    let message = err.to_string();
    assert!(message.contains("surface"), "{message}");
    assert!(message.contains("sidebar"), "{message}");
}

#[test]
fn plugin_manifest_platforms_default_to_both_and_accept_windows_only() {
    let default = PluginManifest::parse(&valid_manifest("bin/example").to_string())
        .expect("default manifest");
    assert_eq!(default.platforms, ["linux", "windows"]);
    assert!(default.supports_platform("linux"));
    assert!(default.supports_platform("windows"));
    assert!(default.is_available_here());

    let mut raw = valid_manifest("bin/example");
    raw["platforms"] = json!(["windows"]);
    let windows = PluginManifest::parse(&raw.to_string()).expect("windows-only manifest");
    assert_eq!(windows.platforms, ["windows"]);
    assert!(!windows.supports_platform("linux"));
}

#[test]
fn plugin_manifest_rejects_empty_duplicate_or_unknown_platforms() {
    for (platforms, needle) in [
        (json!([]), "at least one"),
        (json!(["linux", "linux"]), "more than once"),
        (json!(["macos"]), "macos"),
    ] {
        let mut raw = valid_manifest("bin/example");
        raw["platforms"] = platforms;
        let err = PluginManifest::parse(&raw.to_string()).expect_err("invalid platforms");
        let message = err.to_string();
        assert!(
            message.contains("platforms") || message.contains("platform"),
            "{message}"
        );
        assert!(message.contains(needle), "{message}");
    }
}

#[test]
fn an_executable_manifest_for_another_platform_parses_but_is_unavailable() {
    let mut raw = valid_manifest("bin/example");
    raw["executable"] = executable_map(other_platform(), "bin/example");
    raw["platforms"] = json!([other_platform()]);
    let manifest = PluginManifest::parse(&raw.to_string()).expect("other-platform manifest");
    assert_eq!(manifest.platforms, [other_platform()]);
    assert!(!manifest.is_available_here());

    let err = manifest
        .executable_path(Path::new("/tmp"))
        .expect_err("unavailable executable");
    let message = err.to_string();
    assert!(message.contains("not available on"), "{message}");
    assert!(message.contains(test_platform()), "{message}");

    let dir = tempfile::tempdir().expect("temp dir");
    let package = dir.path().join("example");
    write_package(&package, &raw);
    let loaded = PluginManifest::from_package(&package).expect("no runtime file required here");
    assert!(!loaded.is_available_here());

    let local = app_backed_manifest(&["app:other"]);
    let manifest = PluginManifest::parse(&local.to_string()).expect("local manifest");
    manifest
        .validate_local_install()
        .expect("non-reserved local manifest");
}

#[test]
fn a_native_manifest_for_another_platform_parses_without_a_local_library() {
    let mut raw = native_manifest();
    raw["id"] = json!("snapit");
    raw["platforms"] = json!([other_platform()]);
    raw["library"] = if other_platform() == "windows" {
        json!({"windows": "lib/snapit.dll"})
    } else {
        json!({"linux": "lib/libsnapit.so"})
    };
    let manifest = PluginManifest::parse(&raw.to_string()).expect("other-platform native manifest");
    assert_eq!(manifest.runtime_kind(), PluginRuntimeKind::NativeLibrary);
    assert!(!manifest.is_available_here());
    let err = manifest
        .library_path(Path::new("/tmp"))
        .expect_err("unavailable library");
    assert!(err.to_string().contains("not available on"), "{err}");

    let dir = tempfile::tempdir().expect("temp dir");
    let package = dir.path().join("snapit");
    write_package(&package, &raw);
    let loaded = PluginManifest::from_package(&package).expect("no local library required");
    assert!(!loaded.is_available_here());
}

#[test]
fn every_first_party_plugin_id_is_reserved_for_local_install() {
    assert!(is_reserved_plugin_id("pomodoro"));
    for id in FIRST_PARTY_PLUGIN_IDS {
        assert!(is_reserved_plugin_id(id), "{id}");
        let mut raw = valid_manifest("bin/example");
        raw["id"] = json!(id);
        let manifest =
            PluginManifest::parse(&raw.to_string()).unwrap_or_else(|err| panic!("{id}: {err}"));
        let err = manifest
            .validate_local_install()
            .expect_err("local install must reject a first-party id");
        assert_eq!(
            err.to_string(),
            format!("plugin id '{id}' is reserved for a built-in plugin")
        );
    }
    assert!(!is_reserved_plugin_id("example-plugin"));
}
