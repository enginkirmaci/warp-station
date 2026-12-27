//! Contract tests for the headless plugin manifest and declarative view API.

use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use warp_station_core::plugin::{
    PackageId, PluginAction, PluginActionKind, PluginBlock, PluginListItem, PluginManifest,
    PluginTone, PluginView,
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
