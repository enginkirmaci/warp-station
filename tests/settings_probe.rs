//! Headless draw probe for the Settings page: seeded from the real settings
//! file, two draws without a panic means the card/field/switch tree is sound.

use gpui::TestAppContext;
use gpui::prelude::*;
use std::path::{Path, PathBuf};
use warp_station::net::{NetCommand, TemplateOp};
use warp_station::store::Store;
use warp_station::ui::settings::SettingsPage;
use warp_station_core::plugin::PackageId;
use warpui_kit_platform::packages::{PackageRecord, PackageRegistry, PackageSource};

mod common;

/// Serializes the HOME-swapping probes against each other.
static HOME_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn scratch_home(name: &str) -> PathBuf {
    let home = std::env::temp_dir().join(format!(
        "warp-station-settings-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join(".warp")).expect("scratch .warp");
    // SAFETY: process-global env; serialized against the sibling HOME probes
    unsafe {
        std::env::set_var("HOME", &home);
        #[cfg(windows)]
        std::env::set_var("USERPROFILE", &home);
        std::env::set_var("XDG_CONFIG_HOME", home.join(".config"));
    }
    home
}

fn platform_key() -> &'static str {
    if cfg!(windows) { "windows" } else { "linux" }
}

fn platform_name() -> &'static str {
    if cfg!(windows) {
        "windows-x64"
    } else {
        "linux-x64"
    }
}

fn write_plugin_manifest(
    dir: &Path,
    id: &str,
    name: &str,
    version: &str,
    requires: &[&str],
    executable: Option<&str>,
) {
    let mut manifest = serde_json::json!({
        "schema_version": 1,
        "id": id,
        "name": name,
        "description": format!("{name} test plugin"),
        "version": version,
        "requires": requires,
        "window": false,
    });
    if let Some(executable) = executable {
        manifest["executable"] = serde_json::json!({ platform_key(): executable });
    }
    std::fs::create_dir_all(dir).expect("create plugin package dir");
    std::fs::write(
        dir.join("plugin.json"),
        serde_json::to_string_pretty(&manifest).expect("encode manifest"),
    )
    .expect("write plugin.json");
}

fn write_dummy_executable(path: &Path) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("create executable parent");
    }
    std::fs::write(path, "plugin executable placeholder").expect("write dummy executable");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mut permissions = std::fs::metadata(path)
            .expect("dummy executable metadata")
            .permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(path, permissions).expect("chmod dummy executable");
    }
}

fn relative_plugin_executable() -> PathBuf {
    PathBuf::from("bin").join(format!("plugin{}", std::env::consts::EXE_SUFFIX))
}

fn relative_plugin_executable_text() -> String {
    relative_plugin_executable()
        .to_string_lossy()
        .replace('\\', "/")
}

fn register_app_package(_home: &Path, id: &str) {
    let record = PackageRecord::new(
        PackageId::parse(id).expect("app package id"),
        "Suite App",
        "1.0.0",
        platform_name(),
        PackageSource::Channel {
            channel: "stable".into(),
        },
    );
    PackageRegistry::open()
        .update(|file| {
            file.insert(record)?;
            Ok(())
        })
        .expect("register app package");
}

fn remove_app_package(_home: &Path, id: &str) {
    let id = PackageId::parse(id).expect("app package id");
    PackageRegistry::open()
        .update(|file| {
            file.remove(&id);
            Ok(())
        })
        .expect("remove app package");
}

/// An installed Station plugin package with a runnable-looking dummy
/// executable; enabling it never starts a process until the rail selects it.
fn write_installed_plugin(
    home: &Path,
    id: &str,
    name: &str,
    version: &str,
    requires: &[&str],
) -> PathBuf {
    let dir = home.join(".warp").join("station").join("plugins").join(id);
    let relative = relative_plugin_executable();
    let executable = dir.join(&relative);
    write_dummy_executable(&executable);
    write_plugin_manifest(
        &dir,
        id,
        name,
        version,
        requires,
        Some(&relative_plugin_executable_text()),
    );
    let mut record = PackageRecord::new(
        PackageId::plugin(id).expect("plugin package id"),
        name,
        version,
        platform_name(),
        PackageSource::Channel {
            channel: "stable".into(),
        },
    );
    record.install_dir = Some(dir.clone());
    record.executable = Some(executable.clone());
    record.files = vec![dir.join("plugin.json"), executable];
    record.requires = requires
        .iter()
        .map(|required| PackageId::parse(required).expect("requirement id"))
        .collect();
    PackageRegistry::open()
        .update(|file| {
            file.insert(record)?;
            Ok(())
        })
        .expect("register installed plugin");
    dir
}

/// A source folder a user hands to Add plugin: manifest plus executable,
/// outside Station's installed plugin root.
fn write_plugin_source(home: &Path, id: &str, name: &str, version: &str) -> PathBuf {
    let dir = home.join("sources").join(id);
    let relative = relative_plugin_executable();
    write_dummy_executable(&dir.join(&relative));
    write_plugin_manifest(
        &dir,
        id,
        name,
        version,
        &[],
        Some(&relative_plugin_executable_text()),
    );
    dir
}

fn settings_json(path: &Path) -> serde_json::Value {
    serde_json::from_str(&std::fs::read_to_string(path).expect("read saved settings"))
        .expect("valid settings json")
}

fn page_labels(cx: &mut gpui::VisualTestContext) -> Vec<String> {
    use gpui_kit::test::TestQueryExt as _;
    cx.update(|window, _| {
        window
            .elements()
            .into_iter()
            .filter_map(|element| element.label().map(str::to_string))
            .collect()
    })
}

fn has_label_containing(cx: &mut gpui::VisualTestContext, needle: &str) -> bool {
    page_labels(cx).iter().any(|label| label.contains(needle))
}

/// The Platforms section carries the Azure controls, and the switch saves the
/// integration flag immediately — the same row the live page shows.
#[gpui_kit::gpui::test]
fn the_platforms_section_carries_the_azure_controls(cx: &mut TestAppContext) {
    let _home_guard = HOME_ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let home = std::env::temp_dir().join(format!(
        "warp-station-settings-azure-probe-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join(".warp")).unwrap();
    // SAFETY: process-global env; serialized against the sibling HOME probes
    unsafe {
        std::env::set_var("HOME", &home);
        #[cfg(windows)]
        std::env::set_var("USERPROFILE", &home);
        std::env::set_var("XDG_CONFIG_HOME", home.join(".config"));
    }

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| Store::new(cx, net_tx));
    let (_window_handle, cx) =
        cx.add_window_view(|window, cx| SettingsPage::new(store, window, cx));
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
    click(cx, "settings-platforms");
    cx.update(|window, cx| drop(window.draw(cx)));

    assert!(
        cx.debug_bounds("settings-row-Enable Azure DevOps")
            .is_some(),
        "the Azure switch is in Platforms"
    );
    assert!(
        cx.debug_bounds("settings-field-Azure DevOps PAT").is_some(),
        "the PAT field is in the same section"
    );
    assert!(
        cx.debug_bounds("settings-field-Azure DevOps server URL")
            .is_some(),
        "the server URL field is in the same section"
    );
}

#[gpui_kit::gpui::test]
fn settings_page_draws_all_sections(cx: &mut TestAppContext) {
    let _home_guard = HOME_ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    // the template rows seed their prompt bodies on first render — keep that
    // off the real ~/.warp
    let home = std::env::temp_dir().join(format!(
        "warp-station-settings-draw-probe-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join(".warp")).unwrap();
    // SAFETY: process-global env; serialized against the sibling HOME probes
    unsafe {
        std::env::set_var("HOME", &home);
        // USERPROFILE too: Windows resolves the data root from it first, so a
        // HOME-only scratch leaves the real ~/.warp live for anything that
        // saves through the store's default service
        #[cfg(windows)]
        std::env::set_var("USERPROFILE", &home);
        std::env::set_var("XDG_CONFIG_HOME", home.join(".config"));
    }

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| Store::new(cx, net_tx));
    let (_window_handle, cx) =
        cx.add_window_view(|window, cx| SettingsPage::new(store, window, cx));
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
    click(cx, "settings-appearance");
    cx.update(|window, cx| drop(window.draw(cx)));

    assert!(
        cx.debug_bounds("text-size-normal").is_some(),
        "Appearance carries the shared text size control"
    );
    // the palette is a live picker now, the same control the other apps carry
    for key in ["copper", "plum", "pine", "blue", "gray"] {
        let selector: &'static str = Box::leak(format!("palette-{key}").into_boxed_str());
        assert!(
            cx.debug_bounds(selector).is_some(),
            "Appearance offers the {key} palette"
        );
    }
    assert!(
        cx.debug_bounds("settings-fixed-Palette").is_none(),
        "the fixed Copper row is gone"
    );

    // the switch applies at once, with no Save; the design's row puts it at
    // the end of the row, opposite the label
    let reduce = cx
        .debug_bounds("settings-row-Reduce motion")
        .expect("Appearance carries Reduce motion");
    cx.simulate_click(
        gpui::point(reduce.right() - gpui::px(20.), reduce.center().y),
        gpui::Modifiers::default(),
    );
    cx.run_until_parked();
    assert!(cx.update(|_, _| {
        warp_station_core::settings::SettingsService::open()
            .get()
            .general
            .reduce_motion
    }));
    assert!(warpui_kit_core::motion::reduced());
    warpui_kit_core::motion::set_reduced(false);
    assert!(
        cx.update(|_, _| warp_station_core::settings::SettingsService::open()
            .get()
            .repos
            .max_scan_depth)
            >= 1
    );
}

/// The AI card's Model filtered picker: the pseudo "(server default)" entry the
/// catalog door forwards is hidden, the in-dropdown filter narrows the list, a
/// row click selects and closes, and a click outside the picker dismisses it.
#[gpui_kit::gpui::test]
fn filtered_picker_filters_and_dismisses(cx: &mut TestAppContext) {
    let _home_guard = HOME_ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let home = std::env::temp_dir().join(format!(
        "warp-station-model-picker-probe-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join(".warp")).unwrap();
    // SAFETY: process-global env; serialized against the sibling HOME probes
    unsafe {
        std::env::set_var("HOME", &home);
        // USERPROFILE too: Windows resolves the data root from it first, so a
        // HOME-only scratch leaves the real ~/.warp live for anything that
        // saves through the store's default service
        #[cfg(windows)]
        std::env::set_var("USERPROFILE", &home);
        std::env::set_var("XDG_CONFIG_HOME", home.join(".config"));
    }

    let scratch = home.join(".warp").join("settings.json");
    std::fs::write(&scratch, r#"{"schema_version":1}"#).expect("scratch settings");

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        Store::with_settings(
            net_tx,
            std::sync::Arc::new(warp_station_core::settings::SettingsService::at(
                scratch.clone(),
            )),
        )
    });
    let handle = cx.open_window(
        gpui::size(gpui::px(1400.), gpui::px(3000.)),
        |window, cx| SettingsPage::new(store.clone(), window, cx),
    );
    let mut wcx = gpui::VisualTestContext::from_window(handle.into(), cx);
    wcx.run_until_parked();
    store.update(&mut wcx, |s, _| {
        let mut models: Vec<warp_station_core::opencode::CatalogModel> = vec![
            "(server default)".to_string(),
            "opencode/alpha".into(),
            "other/beta".into(),
        ]
        .into_iter()
        .map(|key| warp_station_core::opencode::CatalogModel {
            key,
            harness: "opencode".into(),
            variants: Vec::new(),
            context_limit: 0,
        })
        .collect();
        models.extend(
            (0..200).map(|ix| warp_station_core::opencode::CatalogModel {
                key: format!("opencode/model-{ix:03}"),
                harness: "opencode".into(),
                variants: Vec::new(),
                context_limit: 0,
            }),
        );
        s.harnesses = warp_station_core::opencode::default_harnesses();
        s.catalog = warp_station_core::opencode::ModelCatalog {
            harnesses: s.harnesses.clone(),
            models,
        };
    });
    wcx.update(|window, cx| drop(window.draw(cx)));
    click(&mut wcx, "settings-ai");

    click(&mut wcx, "model-trigger-Model");
    assert!(
        wcx.debug_bounds("model-panel-Model").is_some(),
        "the picker opens"
    );
    assert!(
        wcx.debug_bounds("model-filter-Model").is_some(),
        "the filter renders inside the picker"
    );
    assert!(wcx.debug_bounds("model-row-opencode/alpha").is_some());
    assert!(
        wcx.debug_bounds("model-row-opencode/model-199").is_none(),
        "the virtualized list only lays out visible rows"
    );
    assert!(
        wcx.debug_bounds("model-row-(server default)").is_none(),
        "the catalog sentinel never becomes a row"
    );

    click(&mut wcx, "model-filter-Model");
    wcx.simulate_input("beta");
    wcx.run_until_parked();
    wcx.update(|window, cx| drop(window.draw(cx)));
    assert!(
        wcx.debug_bounds("model-row-other/beta").is_some(),
        "the filter keeps a match"
    );
    assert!(
        wcx.debug_bounds("model-row-opencode/alpha").is_none(),
        "the filter drops non-matches"
    );

    click(&mut wcx, "model-row-other/beta");
    assert!(
        wcx.debug_bounds("model-panel-Model").is_none(),
        "a pick closes the picker"
    );

    click(&mut wcx, "model-trigger-Model");
    assert!(
        wcx.debug_bounds("model-row-opencode/alpha").is_some(),
        "reopening clears the filter"
    );
    assert!(
        wcx.debug_bounds("model-row-opencode/model-199").is_none(),
        "the virtualized list still only lays out visible rows"
    );
    // The floating picker covers the window with a catcher, so "outside"
    // means a press on that catcher rather than a stray coordinate.
    assert!(
        wcx.debug_bounds("field-catcher").is_some(),
        "the floating picker lays a catcher over the form"
    );
    click(&mut wcx, "field-catcher");
    assert!(
        wcx.debug_bounds("model-panel-Model").is_none(),
        "an outside click dismisses the picker"
    );

    let _ = std::fs::remove_dir_all(&home);
}

/// The Workflow section carries the master, its two narrowed steps and the
/// background-watch switch; flipping the master persists and reveals the
/// step switches it gates.
#[gpui_kit::gpui::test]
fn the_workflow_section_carries_the_flow_switches(cx: &mut TestAppContext) {
    let _home_guard = HOME_ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let home = std::env::temp_dir().join(format!(
        "warp-station-workflow-probe-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join(".warp")).unwrap();
    // SAFETY: process-global env; serialized against the sibling HOME probes
    unsafe {
        std::env::set_var("HOME", &home);
        #[cfg(windows)]
        std::env::set_var("USERPROFILE", &home);
        std::env::set_var("XDG_CONFIG_HOME", home.join(".config"));
    }

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| Store::new(cx, net_tx));
    let (_window_handle, cx) =
        cx.add_window_view(|window, cx| SettingsPage::new(store, window, cx));
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));

    click(cx, "settings-workflow");
    assert!(
        cx.debug_bounds("settings-row-Automate the flow").is_some(),
        "the master switch renders"
    );
    assert!(
        cx.debug_bounds("settings-row-Keep watching in the background")
            .is_some(),
        "the background-watch row renders"
    );
    assert!(
        cx.debug_bounds("settings-row-Watch every run on the branch")
            .is_some(),
        "the watch-all row renders"
    );
    // the two step switches are the master's children: on screen from the
    // start and dimmed while it is off, never removed (a hidden setting
    // cannot be found, and the section must not jump on a flip)
    assert!(
        cx.debug_bounds("settings-row-Open the PR step after push")
            .is_some()
            && cx
                .debug_bounds("settings-row-Open Pipelines after merge")
                .is_some(),
        "the two steps stay on screen while the master is off"
    );

    let row = cx
        .debug_bounds("settings-row-Automate the flow")
        .expect("the master row is on screen");
    cx.simulate_click(
        gpui::point(row.right() - gpui::px(20.), row.center().y),
        gpui::Modifiers::default(),
    );
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
    assert!(
        cx.update(|_, _| {
            warp_station_core::settings::SettingsService::open()
                .get()
                .workflow
                .auto_advance
        }),
        "the master flip persists into the settings file"
    );
    assert!(
        cx.debug_bounds("settings-row-Open the PR step after push")
            .is_some()
            && cx
                .debug_bounds("settings-row-Open Pipelines after merge")
                .is_some(),
        "the two steps stay on screen when the master turns on"
    );

    // and they stay when it turns off again: the flip changes their dim, not
    // their presence
    let row = cx
        .debug_bounds("settings-row-Automate the flow")
        .expect("the master row is still on screen");
    cx.simulate_click(
        gpui::point(row.right() - gpui::px(20.), row.center().y),
        gpui::Modifiers::default(),
    );
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
    assert!(
        !cx.update(|_, _| {
            warp_station_core::settings::SettingsService::open()
                .get()
                .workflow
                .auto_advance
        }),
        "the second flip clears the flag"
    );
    assert!(
        cx.debug_bounds("settings-row-Open the PR step after push")
            .is_some()
            && cx
                .debug_bounds("settings-row-Open Pipelines after merge")
                .is_some(),
        "the steps stay after the master turns off"
    );

    let _ = std::fs::remove_dir_all(&home);
}

/// The AI card's harness radio and Variant picker: the door catalog's
/// harnesses render as radios, switching to dsh scopes the Model picker to
/// that catalog, picking a model exposes its variants, and Save persists the
/// harness/model/variant triple — with no CommitModel left behind.
#[gpui_kit::gpui::test]
fn harness_model_and_variant_persist(cx: &mut TestAppContext) {
    let _home_guard = HOME_ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let home = std::env::temp_dir().join(format!(
        "warp-station-ai-model-probe-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join(".warp")).unwrap();
    // SAFETY: process-global env; set before the store reads settings; the
    // sibling tests serialize on HOME_ENV_LOCK
    unsafe {
        std::env::set_var("HOME", &home);
        // USERPROFILE too: Windows resolves the data root from it first, so a
        // HOME-only scratch leaves the real ~/.warp live for anything that
        // saves through the store's default service
        #[cfg(windows)]
        std::env::set_var("USERPROFILE", &home);
        std::env::set_var("XDG_CONFIG_HOME", home.join(".config"));
    }

    let scratch = home.join(".warp").join("settings.json");
    std::fs::write(
        &scratch,
        r#"{"schema_version":1,"opencode":{"default_model":"zai/glm"},"warp_agent":{"harness":"opencode"}}"#,
    )
    .expect("scratch settings");

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        Store::with_settings(
            net_tx,
            std::sync::Arc::new(warp_station_core::settings::SettingsService::at(
                scratch.clone(),
            )),
        )
    });
    let handle = cx.open_window(
        gpui::size(gpui::px(1400.), gpui::px(3000.)),
        |window, cx| SettingsPage::new(store.clone(), window, cx),
    );
    let mut wcx = gpui::VisualTestContext::from_window(handle.into(), cx);
    wcx.run_until_parked();
    wcx.update(|window, cx| drop(window.draw(cx)));
    click(&mut wcx, "settings-ai");

    assert!(
        wcx.debug_bounds("warp-harness-opencode").is_some(),
        "the opencode radio renders"
    );
    assert!(
        wcx.debug_bounds("warp-harness-dsh").is_some(),
        "the dsh radio renders"
    );

    store.update(&mut wcx, |s, cx| {
        s.harnesses = warp_station_core::opencode::default_harnesses();
        s.catalog = warp_station_core::opencode::ModelCatalog {
            harnesses: s.harnesses.clone(),
            models: vec![
                warp_station_core::opencode::CatalogModel {
                    key: "zai/glm".into(),
                    harness: "opencode".into(),
                    variants: vec!["low".into(), "high".into()],
                    context_limit: 0,
                },
                warp_station_core::opencode::CatalogModel {
                    key: "deepseek-account/deepseek-flash".into(),
                    harness: "dsh".into(),
                    variants: vec!["max".into()],
                    context_limit: 0,
                },
            ],
        };
        cx.notify();
    });
    wcx.run_until_parked();
    wcx.update(|window, cx| drop(window.draw(cx)));

    click(&mut wcx, "warp-harness-dsh");
    click(&mut wcx, "model-trigger-Model");
    assert!(
        wcx.debug_bounds("model-row-deepseek-account/deepseek-flash")
            .is_some(),
        "the dsh catalog is the only list under the dsh radio"
    );
    assert!(
        wcx.debug_bounds("model-row-zai/glm").is_none(),
        "the opencode model is filtered out"
    );
    click(&mut wcx, "model-row-deepseek-account/deepseek-flash");

    click(&mut wcx, "model-trigger-Variant");
    assert!(
        wcx.debug_bounds("variant-row-max").is_some(),
        "the picked model's variant renders"
    );
    click(&mut wcx, "variant-row-max");
    // the page has no Save button: the pick (like every discrete settings
    // action) commits itself
    wcx.run_until_parked();

    let json = std::fs::read_to_string(&scratch).expect("saved settings");
    assert!(
        json.contains("\"harness\": \"dsh\""),
        "harness persisted: {json}"
    );
    assert!(
        json.contains("\"default_model\": \"deepseek-account/deepseek-flash\""),
        "model persisted: {json}"
    );
    assert!(
        json.contains("\"variant\": \"max\""),
        "variant persisted: {json}"
    );
    assert!(
        !json.contains("CommitModel"),
        "no commit model remains: {json}"
    );

    let _ = std::fs::remove_dir_all(&home);
}

/// The Git and workflow section keeps only the branch naming row: the auto
/// fetch, focus gate, auto refresh and focus-sync controls were removed with
/// the feature, so the page must not render any of their selectors and a save
/// must not write their old settings keys.
#[gpui_kit::gpui::test]
fn the_workflow_section_has_no_periodic_fetch_controls(cx: &mut TestAppContext) {
    let _home_guard = HOME_ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let home = std::env::temp_dir().join(format!(
        "warp-station-git-card-probe-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join(".warp")).unwrap();
    // SAFETY: process-global env; set before the store reads settings; the
    // sibling probes take turns behind HOME_ENV_LOCK
    unsafe {
        std::env::set_var("HOME", &home);
        // USERPROFILE too: Windows resolves the data root from it first, so a
        // HOME-only scratch leaves the real ~/.warp live for anything that
        // saves through the store's default service
        #[cfg(windows)]
        std::env::set_var("USERPROFILE", &home);
        std::env::set_var("XDG_CONFIG_HOME", home.join(".config"));
    }

    let scratch = home.join(".warp").join("settings.json");
    std::fs::write(&scratch, r#"{"schema_version":1}"#).expect("scratch settings");

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        Store::with_settings(
            net_tx,
            std::sync::Arc::new(warp_station_core::settings::SettingsService::at(
                scratch.clone(),
            )),
        )
    });
    let handle = cx.open_window(
        gpui::size(gpui::px(1400.), gpui::px(1600.)),
        |window, cx| SettingsPage::new(store, window, cx),
    );
    let cx = gpui::VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
    click(cx, "settings-workflow");

    assert!(
        cx.debug_bounds("settings-field-Branch name prefix")
            .is_some(),
        "the workflow section still holds the branch naming row"
    );
    for gone in [
        "auto-fetch-row",
        "auto-refresh-row",
        "auto-fetch-off",
        "auto-fetch-30",
        "settings-row-Only fetch while active",
        "settings-row-Sync when window activates",
    ] {
        assert!(
            cx.debug_bounds(gone).is_none(),
            "{gone} should not render any more"
        );
    }

    let _ = std::fs::remove_dir_all(&home);
}

/// The AI features card's prompt-template manager. Templates live under the
/// scratch HOME: the three rows render un-customized, a body modified
/// straight on disk badges after the page re-opens, Edit round-trips
/// TemplateIo Read and swaps in the editor (a TemplateLoaded hand-set on the
/// store seeds it), Cancel returns to the rows, and Reset is two-click armed
/// with the confirm landing on the net channel.
#[gpui_kit::gpui::test]
fn prompt_templates_list_edit_reset(cx: &mut TestAppContext) {
    let _home_guard = HOME_ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let home = std::env::temp_dir().join(format!(
        "warp-station-template-probe-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join(".warp")).unwrap();
    // SAFETY: process-global env; serialized against the sibling HOME probe
    unsafe {
        std::env::set_var("HOME", &home);
        // USERPROFILE too: Windows resolves the data root from it first, so a
        // HOME-only scratch leaves the real ~/.warp live for anything that
        // saves through the store's default service
        #[cfg(windows)]
        std::env::set_var("USERPROFILE", &home);
        std::env::set_var("XDG_CONFIG_HOME", home.join(".config"));
    }

    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| Store::new(cx, net_tx));
    let handle = cx.open_window(
        gpui::size(gpui::px(1400.), gpui::px(2600.)),
        |window, cx| SettingsPage::new(store.clone(), window, cx),
    );
    let mut wcx = gpui::VisualTestContext::from_window(handle.into(), cx);
    wcx.run_until_parked();
    wcx.update(|window, cx| drop(window.draw(cx)));
    click(&mut wcx, "settings-ai");

    // the four registry rows render; none is customized yet
    for selector in [
        "template-row-commit-message",
        "template-row-readme",
        "template-row-daily-summary-all",
        "template-row-pull-request-description",
    ] {
        assert!(wcx.debug_bounds(selector).is_some(), "{selector} renders");
    }
    assert!(wcx.debug_bounds("template-customized-readme").is_none());

    // a body modified straight on disk badges once a fresh page re-opens
    std::fs::create_dir_all(home.join(".warp").join("station").join("assistant")).unwrap();
    std::fs::write(
        home.join(".warp")
            .join("station")
            .join("assistant")
            .join("readme.md"),
        "custom {repo_name}",
    )
    .expect("seed a customized body");
    let reopened = cx.open_window(
        gpui::size(gpui::px(1400.), gpui::px(2600.)),
        |window, cx| SettingsPage::new(store.clone(), window, cx),
    );
    let mut wcx = gpui::VisualTestContext::from_window(reopened.into(), cx);
    wcx.run_until_parked();
    wcx.update(|window, cx| drop(window.draw(cx)));
    click(&mut wcx, "settings-ai");
    assert!(
        wcx.debug_bounds("template-customized-readme").is_some(),
        "disk edit badges"
    );
    assert!(
        wcx.debug_bounds("template-customized-commit-message")
            .is_none()
    );

    // Edit swaps the section for the embedded editor and asks for the body
    click(&mut wcx, "template-edit-readme");
    assert!(
        wcx.debug_bounds("template-editor-readme").is_some(),
        "the editor view renders"
    );
    assert!(
        wcx.debug_bounds("template-row-readme").is_none(),
        "the rows are gone"
    );
    assert!(
        matches!(
            last_command(&net_rx),
            Some(NetCommand::TemplateIo { id, op: TemplateOp::Read }) if id == "readme"
        ),
        "Edit sends a readme TemplateIo Read"
    );

    // the async gap: the editor draws empty, then TemplateLoaded landing on
    // the store seeds the buffer (two draws, no panic)
    wcx.update(|window, cx| drop(window.draw(cx)));
    store.update(&mut wcx, |s, _| {
        s.template_loaded = Some(("readme".into(), "custom {repo_name}".into(), true));
    });
    wcx.run_until_parked();
    wcx.update(|window, cx| drop(window.draw(cx)));
    wcx.update(|window, cx| drop(window.draw(cx)));

    // Cancel exits without writing anything
    click(&mut wcx, "template-cancel-readme");
    assert!(
        wcx.debug_bounds("template-editor-readme").is_none(),
        "cancel exits the editor"
    );
    assert!(
        wcx.debug_bounds("template-row-readme").is_some(),
        "the rows are back"
    );

    // Reset is two-click armed; only the confirm reaches the net channel
    click(&mut wcx, "template-reset-readme");
    assert!(net_rx.is_empty(), "the arming click sends nothing");
    click(&mut wcx, "template-reset-readme");
    assert!(
        matches!(
            last_command(&net_rx),
            Some(NetCommand::TemplateIo { id, op: TemplateOp::Reset }) if id == "readme"
        ),
        "the confirm sends a readme TemplateIo Reset"
    );

    let _ = std::fs::remove_dir_all(&home);
}

/// A per-test dynamic selector for the probe helpers that take `&'static str`.
fn leaked(selector: &str) -> &'static str {
    Box::leak(selector.to_string().into_boxed_str())
}

fn click(cx: &mut gpui::VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} missing"));
    cx.simulate_click(
        gpui::Point {
            x: bounds.origin.x + bounds.size.width / 2.,
            y: bounds.origin.y + bounds.size.height / 2.,
        },
        gpui::Modifiers::default(),
    );
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
}

/// The Model picker's refresh control must ask the door to re-read the
/// backend, not reuse the initial load path: before this, the button sent the
/// same cache-served command and the catalog could never change while
/// warp-agent stayed up.
#[gpui_kit::gpui::test]
fn the_model_refresh_asks_the_door_for_a_fresh_catalog(cx: &mut TestAppContext) {
    let _home_guard = HOME_ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let home = std::env::temp_dir().join(format!(
        "warp-station-model-refresh-probe-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join(".warp")).unwrap();
    // SAFETY: process-global env; serialized against the sibling HOME probes
    unsafe {
        std::env::set_var("HOME", &home);
        #[cfg(windows)]
        std::env::set_var("USERPROFILE", &home);
        std::env::set_var("XDG_CONFIG_HOME", home.join(".config"));
    }

    // warp_ready() reads the companion beside the registry's warp-agent; the
    // probe installs a fake GUI + companion, so it exercises the door path
    // instead of the disabled/missing branch.
    common::install_fake_warp_agent(&home);
    let scratch = home.join(".warp").join("settings.json");
    std::fs::write(
        &scratch,
        serde_json::json!({
            "schema_version": 1,
            "warp_agent": {
                "enable_warp_agent": true,
                "harness": "opencode"
            }
        })
        .to_string(),
    )
    .expect("scratch settings");

    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        Store::with_settings(
            net_tx,
            std::sync::Arc::new(warp_station_core::settings::SettingsService::at(
                scratch.clone(),
            )),
        )
    });
    let handle = cx.open_window(
        gpui::size(gpui::px(1400.), gpui::px(3000.)),
        |window, cx| SettingsPage::new(store.clone(), window, cx),
    );
    let mut wcx = gpui::VisualTestContext::from_window(handle.into(), cx);
    wcx.run_until_parked();
    wcx.update(|window, cx| drop(window.draw(cx)));
    click(&mut wcx, "settings-ai");

    // the page construction already sent its initial (cache-served) load
    while net_rx.try_recv().is_ok() {}

    click(&mut wcx, "picker-refresh-Model");
    let mut refreshed = false;
    while let Ok(command) = net_rx.try_recv() {
        if matches!(command, NetCommand::LoadModels { refresh: true, .. }) {
            refreshed = true;
        }
    }
    assert!(
        refreshed,
        "the refresh button must ask warp-agent for a fresh catalog"
    );

    let _ = std::fs::remove_dir_all(&home);
}

/// Drains the net channel and returns the last command (None when idle).
fn last_command(net_rx: &async_channel::Receiver<NetCommand>) -> Option<NetCommand> {
    let mut last = None;
    while let Ok(command) = net_rx.try_recv() {
        last = Some(command);
    }
    last
}

/// The scanning card's "Group repos by folder" switch: it renders seeded
/// from the settings, a click flips it, and Save persists GroupReposByRoot
/// into the scratch file — grouping is a projection toggle, so saving must
/// not send a second rescan.
#[gpui_kit::gpui::test]
fn group_repos_switch_toggles_and_persists(cx: &mut TestAppContext) {
    let _home_guard = HOME_ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let home =
        std::env::temp_dir().join(format!("warp-station-group-switch-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join(".warp")).unwrap();
    // SAFETY: process-global env; set before the store reads settings;
    // serialized against the sibling HOME probes by HOME_ENV_LOCK
    unsafe {
        std::env::set_var("HOME", &home);
        // USERPROFILE too: Windows resolves the data root from it first, so a
        // HOME-only scratch leaves the real ~/.warp live for anything that
        // saves through the store's default service
        #[cfg(windows)]
        std::env::set_var("USERPROFILE", &home);
        std::env::set_var("XDG_CONFIG_HOME", home.join(".config"));
    }

    let scratch = home.join(".warp").join("settings.json");
    std::fs::write(&scratch, r#"{"schema_version":1}"#).expect("scratch settings");

    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        Store::with_settings(
            net_tx,
            std::sync::Arc::new(warp_station_core::settings::SettingsService::at(
                scratch.clone(),
            )),
        )
    });
    let handle = cx.open_window(
        gpui::size(gpui::px(1400.), gpui::px(2400.)),
        |window, cx| SettingsPage::new(store, window, cx),
    );
    let wcx = gpui::VisualTestContext::from_window(handle.into(), cx).into_mut();
    wcx.run_until_parked();
    wcx.update(|window, cx| drop(window.draw(cx)));
    click(wcx, "settings-list");

    assert!(
        wcx.debug_bounds("settings-row-Group repos by folder")
            .is_some(),
        "the grouping switch row renders in the repository-list section"
    );

    // the design's row ends with its control: a click near the right edge
    // flips the switch — and the toggle commits itself, no Save press
    let row = wcx
        .debug_bounds("settings-row-Group repos by folder")
        .expect("grouping switch row bounds");
    wcx.simulate_click(
        gpui::point(row.right() - gpui::px(20.), row.center().y),
        gpui::Modifiers::default(),
    );
    wcx.run_until_parked();
    wcx.update(|window, cx| drop(window.draw(cx)));

    let json = std::fs::read_to_string(&scratch).expect("saved settings");
    assert!(
        json.contains("\"group_repos_by_root\": true"),
        "the grouping toggle persisted (got {json})"
    );

    // grouping applies by reprojecting: the only Scan ever sent is the
    // construction one
    let mut scans = 0;
    while let Ok(command) = net_rx.try_recv() {
        if matches!(command, NetCommand::Scan { .. }) {
            scans += 1;
        }
    }
    assert_eq!(scans, 1, "saving the grouping toggle must not rescan");

    let _ = std::fs::remove_dir_all(&home);
}

/// The scanning card's automatic refresh rows: the focus switch and the
/// minutes field render, toggling/typing persists both keys — and neither
/// write is a scan.
#[gpui_kit::gpui::test]
fn auto_refresh_rows_toggle_and_persist(cx: &mut TestAppContext) {
    use warp_station::net::NetCommand;

    let _home_guard = HOME_ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let home = std::env::temp_dir().join(format!(
        "warp-station-auto-refresh-rows-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join(".warp")).unwrap();
    // SAFETY: process-global env; set before the store reads settings;
    // serialized against the sibling HOME probes by HOME_ENV_LOCK
    unsafe {
        std::env::set_var("HOME", &home);
        #[cfg(windows)]
        std::env::set_var("USERPROFILE", &home);
        std::env::set_var("XDG_CONFIG_HOME", home.join(".config"));
    }

    let scratch = home.join(".warp").join("settings.json");
    std::fs::write(&scratch, r#"{"schema_version":1}"#).expect("scratch settings");

    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        let mut store = Store::with_settings(
            net_tx,
            std::sync::Arc::new(warp_station_core::settings::SettingsService::at(
                scratch.clone(),
            )),
        );
        // the constructor's startup scan is not this probe's subject
        store.scanning = false;
        store
    });
    while net_rx.try_recv().is_ok() {}
    let handle = cx.open_window(
        gpui::size(gpui::px(1400.), gpui::px(2400.)),
        |window, cx| SettingsPage::new(store, window, cx),
    );
    let wcx = gpui::VisualTestContext::from_window(handle.into(), cx).into_mut();
    wcx.run_until_parked();
    wcx.update(|window, cx| drop(window.draw(cx)));
    click(wcx, "settings-list");

    assert!(
        wcx.debug_bounds("settings-row-Refresh on focus").is_some(),
        "the focus switch row renders in the repository-list section"
    );
    assert!(
        wcx.debug_bounds("settings-row-Auto-refresh every")
            .is_some(),
        "the minutes row renders in the repository-list section"
    );
    assert!(
        wcx.debug_bounds("settings-field-Auto-refresh every")
            .is_some(),
        "the minutes field renders"
    );

    // the focus switch ends its row: a click near the right edge flips it
    let row = wcx
        .debug_bounds("settings-row-Refresh on focus")
        .expect("focus switch row bounds");
    wcx.simulate_click(
        gpui::point(row.right() - gpui::px(20.), row.center().y),
        gpui::Modifiers::default(),
    );
    wcx.run_until_parked();
    let json = std::fs::read_to_string(&scratch).expect("saved settings");
    assert!(
        json.contains("\"auto_refresh_on_focus\": false"),
        "the focus switch persisted (got {json})"
    );

    // the field starts empty; select-all + type 15 and let the debounce land
    let field = wcx
        .debug_bounds("settings-field-Auto-refresh every")
        .expect("minutes field bounds");
    wcx.simulate_click(field.center(), gpui::Modifiers::default());
    wcx.run_until_parked();
    wcx.simulate_keystrokes("ctrl-a");
    wcx.simulate_input("15");
    wcx.executor()
        .advance_clock(std::time::Duration::from_millis(700));
    wcx.run_until_parked();
    let json = std::fs::read_to_string(&scratch).expect("saved settings");
    assert!(
        json.contains("\"auto_refresh_minutes\": 15"),
        "the minutes field persisted (got {json})"
    );

    let mut scans = 0;
    while let Ok(command) = net_rx.try_recv() {
        if matches!(command, NetCommand::Scan { .. }) {
            scans += 1;
        }
    }
    assert_eq!(scans, 0, "settings changes never rescan on their own");

    let _ = std::fs::remove_dir_all(&home);
}

/// The repository-list card's "Tag repositories with AI" switch: a click
/// flips and persists `repos.auto_tag_with_ai` without starting a scan (or a
/// tag pass) — the next scan, or the Status card's action, is what tags.
#[gpui_kit::gpui::test]
fn auto_tag_with_ai_switch_toggles_and_persists(cx: &mut TestAppContext) {
    use warp_station::net::NetCommand;

    let _home_guard = HOME_ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let home = std::env::temp_dir().join(format!(
        "warp-station-auto-tag-switch-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join(".warp")).unwrap();
    // SAFETY: process-global env; set before the store reads settings;
    // serialized against the sibling HOME probes by HOME_ENV_LOCK
    unsafe {
        std::env::set_var("HOME", &home);
        // USERPROFILE too: Windows resolves the data root from it first
        #[cfg(windows)]
        std::env::set_var("USERPROFILE", &home);
        std::env::set_var("XDG_CONFIG_HOME", home.join(".config"));
    }

    let scratch = home.join(".warp").join("settings.json");
    std::fs::write(&scratch, r#"{"schema_version":1}"#).expect("scratch settings");

    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        let mut store = Store::with_settings(
            net_tx,
            std::sync::Arc::new(warp_station_core::settings::SettingsService::at(
                scratch.clone(),
            )),
        );
        // the constructor's startup scan is not this probe's subject
        store.scanning = false;
        store
    });
    while net_rx.try_recv().is_ok() {}
    let handle = cx.open_window(
        gpui::size(gpui::px(1400.), gpui::px(2400.)),
        |window, cx| SettingsPage::new(store, window, cx),
    );
    let wcx = gpui::VisualTestContext::from_window(handle.into(), cx).into_mut();
    wcx.run_until_parked();
    wcx.update(|window, cx| drop(window.draw(cx)));
    click(wcx, "settings-list");

    assert!(
        wcx.debug_bounds("settings-row-Tag repositories with AI")
            .is_some(),
        "the AI tags switch row renders in the repository-list section"
    );

    // the row ends with its control: a click near the right edge flips it,
    // and the toggle commits itself
    let row = wcx
        .debug_bounds("settings-row-Tag repositories with AI")
        .expect("AI tags switch row bounds");
    wcx.simulate_click(
        gpui::point(row.right() - gpui::px(20.), row.center().y),
        gpui::Modifiers::default(),
    );
    wcx.run_until_parked();
    wcx.update(|window, cx| drop(window.draw(cx)));

    let json = std::fs::read_to_string(&scratch).expect("saved settings");
    assert!(
        json.contains("\"auto_tag_with_ai\": true"),
        "the AI tags switch persisted (got {json})"
    );

    let mut scans = 0;
    let mut tag_runs = 0;
    while let Ok(command) = net_rx.try_recv() {
        match command {
            NetCommand::Scan { .. } => scans += 1,
            NetCommand::TagRepos { .. } => tag_runs += 1,
            _ => {}
        }
    }
    assert_eq!(
        scans, 0,
        "turning AI tagging on saves the switch without starting a scan"
    );
    assert_eq!(
        tag_runs, 0,
        "turning AI tagging on queues no README tag run"
    );

    let _ = std::fs::remove_dir_all(&home);
}

/// The group-depth picker: it renders only while grouping is on, a segment
/// click selects that depth, and Save persists GroupRootDepth — still
/// without a rescan, like the grouping toggle.
#[gpui_kit::gpui::test]
fn group_depth_picker_renders_grouped_and_persists(cx: &mut TestAppContext) {
    let _home_guard = HOME_ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let home =
        std::env::temp_dir().join(format!("warp-station-group-depth-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join(".warp")).unwrap();
    // SAFETY: process-global env; set before the store reads settings;
    // serialized against the sibling HOME probes by HOME_ENV_LOCK
    unsafe {
        std::env::set_var("HOME", &home);
        // USERPROFILE too: Windows resolves the data root from it first, so a
        // HOME-only scratch leaves the real ~/.warp live for anything that
        // saves through the store's default service
        #[cfg(windows)]
        std::env::set_var("USERPROFILE", &home);
        std::env::set_var("XDG_CONFIG_HOME", home.join(".config"));
    }

    let scratch = home.join(".warp").join("settings.json");
    std::fs::write(
        &scratch,
        r#"{"schema_version":1,"repos":{"group_repos_by_root":true}}"#,
    )
    .expect("scratch settings");

    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        Store::with_settings(
            net_tx,
            std::sync::Arc::new(warp_station_core::settings::SettingsService::at(
                scratch.clone(),
            )),
        )
    });
    let handle = cx.open_window(
        gpui::size(gpui::px(1400.), gpui::px(2400.)),
        |window, cx| SettingsPage::new(store, window, cx),
    );
    let wcx = gpui::VisualTestContext::from_window(handle.into(), cx).into_mut();
    wcx.run_until_parked();
    wcx.update(|window, cx| drop(window.draw(cx)));
    click(wcx, "settings-list");

    assert!(
        wcx.debug_bounds("group-depth-row").is_some(),
        "the depth picker renders while grouping is on"
    );

    let segment = wcx.debug_bounds("group-depth-2").expect("depth-2 segment");
    wcx.simulate_click(segment.center(), gpui::Modifiers::default());
    wcx.run_until_parked();
    wcx.update(|window, cx| drop(window.draw(cx)));
    // the pick commits itself — the page has no Save button
    let json = std::fs::read_to_string(&scratch).expect("saved settings");
    assert!(
        json.contains("\"group_root_depth\": 2"),
        "the picked depth persisted (got {json})"
    );

    let mut scans = 0;
    while let Ok(command) = net_rx.try_recv() {
        if matches!(command, NetCommand::Scan { .. }) {
            scans += 1;
        }
    }
    assert_eq!(scans, 1, "saving the depth must not rescan");

    let _ = std::fs::remove_dir_all(&home);
}

/// The External tools card's cross-repo code search pair: the switch renders
/// (absent settings = enabled, the absence-tolerant opt-out), the ripgrep
/// field seeds with the default, and Save persists the opt-out flag plus the
/// typed executable name into the scratch file.
#[gpui_kit::gpui::test]
fn code_search_rows_render_and_persist(cx: &mut TestAppContext) {
    let _home_guard = HOME_ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let home =
        std::env::temp_dir().join(format!("warp-station-code-search-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join(".warp")).unwrap();
    // SAFETY: process-global env; set before the store reads settings;
    // serialized against the sibling HOME probes by HOME_ENV_LOCK
    unsafe {
        std::env::set_var("HOME", &home);
        // USERPROFILE too: Windows resolves the data root from it first, so a
        // HOME-only scratch leaves the real ~/.warp live for anything that
        // saves through the store's default service
        #[cfg(windows)]
        std::env::set_var("USERPROFILE", &home);
        std::env::set_var("XDG_CONFIG_HOME", home.join(".config"));
    }

    let scratch = home.join(".warp").join("settings.json");
    std::fs::write(&scratch, r#"{"schema_version":1}"#).expect("scratch settings");

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        Store::with_settings(
            net_tx,
            std::sync::Arc::new(warp_station_core::settings::SettingsService::at(
                scratch.clone(),
            )),
        )
    });
    let handle = cx.open_window(
        gpui::size(gpui::px(1400.), gpui::px(2400.)),
        |window, cx| SettingsPage::new(store, window, cx),
    );
    let wcx = gpui::VisualTestContext::from_window(handle.into(), cx).into_mut();
    wcx.run_until_parked();
    wcx.update(|window, cx| drop(window.draw(cx)));
    click(wcx, "settings-tools");

    assert!(
        wcx.debug_bounds("settings-row-Cross-repo code search")
            .is_some(),
        "the code search switch row renders in the External tools card"
    );
    assert!(
        wcx.debug_bounds("settings-field-ripgrep executable")
            .is_some(),
        "the ripgrep executable field row renders"
    );

    // the design's row ends with its control: a click near the right edge
    // flips it off
    let row = wcx
        .debug_bounds("settings-row-Cross-repo code search")
        .expect("code search switch row bounds");
    wcx.simulate_click(
        gpui::point(row.right() - gpui::px(20.), row.center().y),
        gpui::Modifiers::default(),
    );
    wcx.run_until_parked();

    // the field seeds "rg"; select-all + type replaces it with a custom name
    let field = wcx
        .debug_bounds("settings-field-ripgrep executable")
        .expect("ripgrep field bounds");
    // the design's `.setting .field`: 340 wide at the 36 control height
    assert_eq!(
        field.size.width,
        gpui::px(340.),
        "a settings field is 340 wide"
    );
    assert_eq!(
        field.size.height,
        gpui::px(warpui_kit_core::shell::scaled(36.)),
        "a settings field is the shared field height"
    );
    // the design's row puts the field at the end, opposite its label
    wcx.simulate_click(
        gpui::point(field.right() - gpui::px(120.), field.center().y),
        gpui::Modifiers::default(),
    );
    wcx.run_until_parked();
    wcx.simulate_keystrokes("ctrl-a");
    wcx.simulate_input("rgz");
    // a keystroke commit is debounced: beat the clock past it, no Save press
    wcx.executor()
        .advance_clock(std::time::Duration::from_millis(700));
    wcx.run_until_parked();

    let json = std::fs::read_to_string(&scratch).expect("saved settings");
    assert!(
        json.contains("\"enable_code_search\": false"),
        "the opt-out persisted (got {json})"
    );
    assert!(
        json.contains("\"code_search_executable\": \"rgz\""),
        "the executable persisted (got {json})"
    );

    let _ = std::fs::remove_dir_all(&home);
}

/// The enable switches are independent cards: the OpenCode and DeepSeek CLI
/// switches (with their executable fields) and the warp-agent AI switch each
/// render while the *other* features are off. Fusing them again would show up
/// here.
#[gpui_kit::gpui::test]
fn opencode_cli_and_warp_agent_switches_are_separate(cx: &mut TestAppContext) {
    let _home_guard = HOME_ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let home =
        std::env::temp_dir().join(format!("warp-station-switch-split-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join(".warp")).unwrap();
    // SAFETY: process-global env; set before the store reads settings;
    // serialized against the sibling HOME probes by HOME_ENV_LOCK
    unsafe {
        std::env::set_var("HOME", &home);
        // USERPROFILE too: Windows resolves the data root from it first, so a
        // HOME-only scratch leaves the real ~/.warp live for anything that
        // saves through the store's default service
        #[cfg(windows)]
        std::env::set_var("USERPROFILE", &home);
        std::env::set_var("XDG_CONFIG_HOME", home.join(".config"));
    }

    // the CLIs on, warp-agent off: each switch must own its own controls
    let scratch = home.join(".warp").join("settings.json");
    std::fs::write(
        &scratch,
        r#"{"schema_version":1,"opencode":{"enable_opencode":true},"deepseek":{"enable_deepseek":true},"warp_agent":{"enable_warp_agent":false}}"#,
    )
    .expect("scratch settings");

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        Store::with_settings(
            net_tx,
            std::sync::Arc::new(warp_station_core::settings::SettingsService::at(
                scratch.clone(),
            )),
        )
    });
    let handle = cx.open_window(
        gpui::size(gpui::px(1400.), gpui::px(2400.)),
        |window, cx| SettingsPage::new(store, window, cx),
    );
    let wcx = gpui::VisualTestContext::from_window(handle.into(), cx).into_mut();
    wcx.run_until_parked();
    wcx.update(|window, cx| drop(window.draw(cx)));
    click(wcx, "settings-tools");

    assert!(
        wcx.debug_bounds("settings-row-Enable OpenCode").is_some(),
        "the OpenCode CLI switch renders with warp-agent off"
    );
    assert!(
        wcx.debug_bounds("settings-field-OpenCode executable")
            .is_some(),
        "the OpenCode executable field sits in the CLI card"
    );
    assert!(
        wcx.debug_bounds("settings-row-Enable DeepSeek").is_some(),
        "the DeepSeek CLI switch renders with warp-agent off"
    );
    assert!(
        wcx.debug_bounds("settings-field-DeepSeek executable")
            .is_some(),
        "the DeepSeek executable field sits in the CLI card"
    );
    click(wcx, "settings-ai");
    assert!(
        wcx.debug_bounds("settings-row-Enable warp-agent").is_some(),
        "the warp-agent switch renders independently of the CLI switch"
    );

    let _ = std::fs::remove_dir_all(&home);
}

/// The head keeps its actions inside the pane on every section: a long hint
/// used to widen the row and push the actions past the window edge. The page
/// autosaves now, so the one action left in the head is Data folder.
#[gpui_kit::gpui::test]
fn the_settings_head_keeps_its_actions_inside_the_pane(cx: &mut TestAppContext) {
    let _home_guard = HOME_ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let home = std::env::temp_dir().join(format!(
        "warp-station-settings-head-probe-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join(".warp")).unwrap();
    // SAFETY: process-global env; serialized against the sibling HOME probes
    unsafe {
        std::env::set_var("HOME", &home);
        // USERPROFILE too: Windows resolves the data root from it first, so a
        // HOME-only scratch leaves the real ~/.warp live for anything that
        // saves through the store's default service
        #[cfg(windows)]
        std::env::set_var("USERPROFILE", &home);
        std::env::set_var("XDG_CONFIG_HOME", home.join(".config"));
    }

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| Store::new(cx, net_tx));
    let (_window_handle, cx) =
        cx.add_window_view(|window, cx| SettingsPage::new(store, window, cx));
    cx.run_until_parked();
    // the window the app actually opens at, at the owner's desktop scale: the
    // head only overflowed at this width, not at the maximized test default.
    // The height is taller than the owner's so all eleven rail rows can be
    // clicked: the overflow this checks is horizontal.
    cx.simulate_scale_factor_change(1.1667);
    cx.simulate_resize(gpui::size(gpui::px(1280.), gpui::px(1000.)));
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
    cx.update(|window, cx| drop(window.draw(cx)));

    // every section's head, through the rail's real ids: a misspelt selector
    // used to make this loop re-check General and pass
    for section in [
        "settings-general",
        "settings-appearance",
        "settings-notifications",
        "settings-scanning",
        "settings-list",
        "settings-workflow",
        "settings-tools",
        "settings-ai",
        "settings-apps",
        "settings-plugins",
        "settings-platforms",
    ] {
        assert!(
            cx.debug_bounds(section).is_some(),
            "{section} is a row of the settings rail"
        );
        click(cx, section);
        cx.update(|window, cx| drop(window.draw(cx)));
        let pane = cx.debug_bounds("settings-detail").expect("detail pane");
        if section == "settings-appearance" {
            // Appearance applies at once and has nothing to save, so the
            // design gives its head no action
            assert!(
                cx.debug_bounds("settings-open-folder").is_none(),
                "Appearance's head carries no Data folder action"
            );
        } else {
            let folder = cx
                .debug_bounds("settings-open-folder")
                .unwrap_or_else(|| panic!("{section} carries the head's Data folder action"));
            assert!(
                folder.right() <= pane.right(),
                "{section}: the head action {folder:?} runs past the pane {pane:?}"
            );
        }
        assert!(
            cx.debug_bounds("settings-save").is_none(),
            "{section}: the Save button is gone — the page autosaves"
        );
    }
}

/// The Notifications section: the desktop mirror's rows render, and a flip of
/// the master switch lands in the settings file (the store re-opens and reads
/// the written graph, like the Reduce-motion check does).
#[gpui_kit::gpui::test]
fn notifications_section_rows_persist(cx: &mut TestAppContext) {
    let _home_guard = HOME_ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let home = std::env::temp_dir().join(format!(
        "warp-station-notifications-probe-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join(".warp")).unwrap();
    // SAFETY: process-global env; serialized against the sibling HOME probes
    unsafe {
        std::env::set_var("HOME", &home);
        // USERPROFILE too: Windows resolves the data root from it first, so a
        // HOME-only scratch leaves the real ~/.warp live for anything that
        // saves through the store's default service
        #[cfg(windows)]
        std::env::set_var("USERPROFILE", &home);
        std::env::set_var("XDG_CONFIG_HOME", home.join(".config"));
    }

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| Store::new(cx, net_tx));
    let (_window_handle, cx) =
        cx.add_window_view(|window, cx| SettingsPage::new(store, window, cx));
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));

    click(cx, "settings-notifications");
    cx.update(|window, cx| drop(window.draw(cx)));
    assert!(
        cx.debug_bounds("settings-row-Desktop notifications")
            .is_some(),
        "the master switch renders"
    );
    assert!(
        cx.debug_bounds("settings-row-Only while unfocused")
            .is_some(),
        "the unfocused gate renders"
    );
    for row in [
        "settings-row-Errors",
        "settings-row-Action confirmations",
        "settings-row-Pipeline results",
    ] {
        assert!(
            cx.debug_bounds(row).is_some(),
            "the category rows render ({row})"
        );
    }

    // flip the master switch off (the switch sits at the row's end) and the
    // write-through lands in the settings file without a Save press
    let row = cx
        .debug_bounds("settings-row-Desktop notifications")
        .expect("the master row is on screen");
    cx.simulate_click(
        gpui::point(row.right() - gpui::px(20.), row.center().y),
        gpui::Modifiers::default(),
    );
    cx.run_until_parked();
    assert!(
        !cx.update(|_, _| {
            warp_station_core::settings::SettingsService::open()
                .get()
                .notifications
                .enabled
        }),
        "the flip persists into the settings file"
    );

    let _ = std::fs::remove_dir_all(&home);
}

/// The Repositories card seeds its Scan-folders area when the page is built,
/// and a text edit commits the whole page. A repository added from the
/// Add-Repositories dialog after that is shown in the area on the next draw,
/// but a save must still keep it instead of writing the launch list back over
/// the roots the add persisted.
#[gpui_kit::gpui::test]
fn settings_save_keeps_scan_roots_added_after_the_page_opened(cx: &mut TestAppContext) {
    let _home_guard = HOME_ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let home = std::env::temp_dir().join(format!(
        "warp-station-scan-root-probe-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join(".warp")).unwrap();
    // SAFETY: process-global env; serialized against the sibling HOME probes
    unsafe {
        std::env::set_var("HOME", &home);
        #[cfg(windows)]
        std::env::set_var("USERPROFILE", &home);
        std::env::set_var("XDG_CONFIG_HOME", home.join(".config"));
    }

    let scratch = home.join(".warp").join("settings.json");
    std::fs::write(
        &scratch,
        r#"{"schema_version":1,"repos":{"repo_scan_folders":["/roots/alpha"]}}"#,
    )
    .expect("scratch settings");

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        Store::with_settings(
            net_tx,
            std::sync::Arc::new(warp_station_core::settings::SettingsService::at(
                scratch.clone(),
            )),
        )
    });
    let handle = cx.open_window(
        gpui::size(gpui::px(1400.), gpui::px(2600.)),
        |window, cx| SettingsPage::new(store.clone(), window, cx),
    );
    let mut wcx = gpui::VisualTestContext::from_window(handle.into(), cx);
    wcx.run_until_parked();
    wcx.update(|window, cx| drop(window.draw(cx)));

    // the Add dialog's commit lands after this page was built
    store.update(&mut wcx, |s, cx| {
        s.register_repos(
            &[warp_station_core::scan::ScannedRepo {
                name: "beta".into(),
                folder_path: std::path::PathBuf::from("/roots/beta"),
                solution_path: None,
                tags: Vec::new(),
            }],
            cx,
        )
    });
    let saved = std::fs::read_to_string(&scratch).unwrap_or_default();
    assert!(
        saved.contains("/roots/beta"),
        "the add persists its root: {saved}"
    );

    // any text edit commits the whole page after 600ms; the edit is elsewhere,
    // so the Scan-folders area carries the launch list plus the added root
    click(&mut wcx, "settings-workflow");
    click(&mut wcx, "settings-field-Branch name prefix");
    wcx.simulate_input("x");
    wcx.run_until_parked();
    wcx.executor()
        .advance_clock(std::time::Duration::from_millis(700));
    wcx.run_until_parked();

    let saved = std::fs::read_to_string(&scratch).unwrap_or_default();
    assert!(
        saved.contains("/roots/beta"),
        "a settings save keeps the root the add persisted: {saved}"
    );
    assert!(
        saved.contains("/roots/alpha"),
        "the page's own root survives too: {saved}"
    );

    // beta is part of the area's baseline by now, so a second keystroke must
    // not read the saved root as a deletion the user made
    wcx.simulate_input("y");
    wcx.run_until_parked();
    wcx.executor()
        .advance_clock(std::time::Duration::from_millis(700));
    wcx.run_until_parked();
    let saved = std::fs::read_to_string(&scratch).unwrap_or_default();
    assert!(
        saved.contains("/roots/beta"),
        "a later save keeps it too: {saved}"
    );

    let _ = std::fs::remove_dir_all(&home);
}

/// The Scan folders area follows a root another surface added while the page
/// was open: the "I added my first repository and the settings list stayed
/// empty until I restarted the app" report.
#[gpui_kit::gpui::test]
fn scan_folders_area_shows_a_root_added_while_the_page_was_open(cx: &mut TestAppContext) {
    let _home_guard = HOME_ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let home = std::env::temp_dir().join(format!("warp-station-scan-live-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join(".warp")).unwrap();
    // SAFETY: process-global env; serialized against the sibling HOME probes
    unsafe {
        std::env::set_var("HOME", &home);
        #[cfg(windows)]
        std::env::set_var("USERPROFILE", &home);
        std::env::set_var("XDG_CONFIG_HOME", home.join(".config"));
    }

    let scratch = home.join(".warp").join("settings.json");
    std::fs::write(
        &scratch,
        r#"{"schema_version":1,"repos":{"repo_scan_folders":["/roots/alpha"]}}"#,
    )
    .expect("scratch settings");

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        Store::with_settings(
            net_tx,
            std::sync::Arc::new(warp_station_core::settings::SettingsService::at(
                scratch.clone(),
            )),
        )
    });
    let (page, cx) = cx.add_window_view(|window, cx| SettingsPage::new(store.clone(), window, cx));
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
    click(cx, "settings-scanning");

    let opened = page.read_with(cx, |page, cx| page.scan_folders_text(cx));
    assert!(
        opened.contains("/roots/alpha"),
        "the seeded root shows: {opened}"
    );

    // the Add-Repositories dialog commits after this page was built
    store.update(cx, |store, cx| {
        store.register_repos(
            &[warp_station_core::scan::ScannedRepo {
                name: "beta".into(),
                folder_path: std::path::PathBuf::from("/roots/beta"),
                solution_path: None,
                tags: Vec::new(),
            }],
            cx,
        )
    });
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));

    let text = page.read_with(cx, |page, cx| page.scan_folders_text(cx));
    assert!(
        text.contains("/roots/beta"),
        "the added repository shows without a restart: {text}"
    );
    assert!(
        text.contains("/roots/alpha"),
        "the page's own root stays: {text}"
    );

    let _ = std::fs::remove_dir_all(&home);
}

/// The rail's grouping contract: three family headings over eleven sections, each
/// section's topic headings, the rows that moved between sections, and the
/// switches that keep their children on screen while they are off.
#[gpui_kit::gpui::test]
fn settings_rail_groups_sections_into_families(cx: &mut TestAppContext) {
    let _home_guard = HOME_ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let home = std::env::temp_dir().join(format!(
        "warp-station-settings-groups-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join(".warp")).unwrap();
    // SAFETY: process-global env; serialized against the sibling HOME probes
    unsafe {
        std::env::set_var("HOME", &home);
        #[cfg(windows)]
        std::env::set_var("USERPROFILE", &home);
        std::env::set_var("XDG_CONFIG_HOME", home.join(".config"));
    }
    let scratch = home.join(".warp").join("settings.json");
    std::fs::write(&scratch, r#"{"schema_version":1}"#).expect("scratch settings");
    // Suite apps rows are activation of installed app packages; this probe is
    // about the rail and section contents, so the packages are present. An
    // unrelated app package must not add a row of its own.
    register_app_package(&home, "app:warp-notes");
    register_app_package(&home, "app:companion");
    register_app_package(&home, "app:warp-snapit");

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        Store::with_settings(
            net_tx,
            std::sync::Arc::new(warp_station_core::settings::SettingsService::at(
                scratch.clone(),
            )),
        )
    });
    let handle = cx.open_window(
        gpui::size(gpui::px(1400.), gpui::px(2600.)),
        |window, cx| SettingsPage::new(store, window, cx),
    );
    let mut wcx = gpui::VisualTestContext::from_window(handle.into(), cx);
    wcx.run_until_parked();
    wcx.update(|window, cx| drop(window.draw(cx)));

    // the rail: three family headings over ten sections
    for family in [
        "settings-family-Application",
        "settings-family-Repositories",
        "settings-family-Apps and tools",
    ] {
        assert!(
            wcx.debug_bounds(family).is_some(),
            "{family} heads the rail"
        );
    }
    for section in [
        "settings-general",
        "settings-appearance",
        "settings-notifications",
        "settings-scanning",
        "settings-list",
        "settings-workflow",
        "settings-tools",
        "settings-ai",
        "settings-apps",
        "settings-plugins",
        "settings-platforms",
    ] {
        assert!(
            wcx.debug_bounds(section).is_some(),
            "{section} is a rail row"
        );
    }
    for gone in [
        "settings-repositories",
        "settings-git",
        "settings-integrations",
    ] {
        assert!(wcx.debug_bounds(gone).is_none(), "{gone} is renamed");
    }

    // Scanning keeps the walker's inputs, then what it counts as a repository
    click(&mut wcx, "settings-scanning");
    assert!(
        wcx.debug_bounds("settings-row-Scan folders").is_some(),
        "the folder area renders"
    );
    assert!(
        wcx.debug_bounds("settings-topic-What counts as a repository")
            .is_some(),
        "the recognition rules sit under their own topic"
    );
    assert!(
        wcx.debug_bounds("settings-field-Git folder pattern")
            .is_some(),
        "the git folder pattern is in Scanning"
    );
    assert!(
        wcx.debug_bounds("settings-field-Notes store path")
            .is_none(),
        "the notes store path left General"
    );

    // Repository list: the grouping switch keeps its depth row on screen while
    // it is off
    click(&mut wcx, "settings-list");
    assert!(
        wcx.debug_bounds("settings-row-Group repos by folder")
            .is_some(),
        "the grouping switch renders"
    );
    assert!(
        wcx.debug_bounds("group-depth-row").is_some(),
        "the depth row stays while grouping is off"
    );
    assert!(
        wcx.debug_bounds("settings-topic-Refresh").is_some(),
        "refresh has its own topic"
    );
    assert!(
        wcx.debug_bounds("settings-row-Refresh on focus").is_some(),
        "the focus switch is under Refresh"
    );

    // Git and workflow: branch naming, the flow master and its steps, watching
    click(&mut wcx, "settings-workflow");
    assert!(
        wcx.debug_bounds("settings-field-Branch name prefix")
            .is_some(),
        "branch naming is in Git and workflow"
    );
    assert!(
        wcx.debug_bounds("settings-topic-Flow").is_some(),
        "the flow has its own topic"
    );
    assert!(
        wcx.debug_bounds("settings-row-Open the PR step after push")
            .is_some(),
        "the flow steps stay on screen while the master is off"
    );

    // External tools: one block per tool under three topics
    click(&mut wcx, "settings-tools");
    for topic_selector in [
        "settings-topic-Terminal",
        "settings-topic-Code search",
        "settings-topic-CLI launchers",
    ] {
        assert!(
            wcx.debug_bounds(topic_selector).is_some(),
            "{topic_selector} renders"
        );
    }
    assert!(
        wcx.debug_bounds("settings-row-Enable VS Code").is_some(),
        "the VS Code block leads the section"
    );
    assert!(
        wcx.debug_bounds("settings-topic-Station tools").is_none(),
        "the old Station tools topic is gone: tool plugins live in Plugins"
    );
    assert!(
        wcx.debug_bounds("settings-row-Enable Clipboard Password")
            .is_none(),
        "the Clipboard Password switch moved to its plugin page"
    );
    if cfg!(windows) {
        assert!(
            wcx.debug_bounds("settings-row-Enable Visual Studio")
                .is_some(),
            "Visual Studio renders on Windows"
        );
        assert!(
            wcx.debug_bounds("settings-field-Visual Studio executable")
                .is_some(),
            "its renamed executable field renders"
        );
    } else {
        assert!(
            wcx.debug_bounds("settings-row-Enable Visual Studio")
                .is_none(),
            "the Windows-only launcher has no rows elsewhere"
        );
        assert!(
            wcx.debug_bounds("settings-field-Visual Studio executable")
                .is_none(),
            "its executable field is Windows-only too"
        );
    }

    // AI: the assistant, the defaults it seeds, the templates
    click(&mut wcx, "settings-ai");
    assert!(
        wcx.debug_bounds("settings-topic-Defaults").is_some(),
        "the defaults have their own topic"
    );
    assert!(
        wcx.debug_bounds("settings-topic-Prompt templates")
            .is_some(),
        "the templates have their own topic"
    );
    assert!(
        wcx.debug_bounds("settings-field-warp-agent executable")
            .is_none(),
        "the warp-agent path comes from the app registry, not Settings"
    );

    // Suite apps: the notes store path lives here; SnapIt's auto-start moved
    // to its own tool plugin page.
    click(&mut wcx, "settings-apps");
    assert!(
        wcx.debug_bounds("settings-field-Notes store path")
            .is_some(),
        "the notes store path lives with warp-notes"
    );
    assert!(
        wcx.debug_bounds("settings-row-Start SnapIt automatically")
            .is_none(),
        "SnapIt's auto-start row moved to the plugin page"
    );
    // The suite-app binary paths come from the app registry now: the section
    // may not offer an executable field for them.
    for removed in [
        "warp-notes executable",
        "warp-pomodoro executable",
        "SnapIt executable",
    ] {
        let selector: &'static str =
            Box::leak(format!("settings-field-{removed}").into_boxed_str());
        assert!(
            wcx.debug_bounds(selector).is_none(),
            "{removed} is no longer a setting"
        );
    }

    // Platforms: the two verb switches, not the bare nouns
    click(&mut wcx, "settings-platforms");
    assert!(
        wcx.debug_bounds("settings-row-Enable GitHub").is_some(),
        "GitHub's switch says what it does"
    );
    assert!(
        wcx.debug_bounds("settings-row-Enable Azure DevOps")
            .is_some(),
        "Azure's switch says what it does"
    );
    assert!(
        wcx.debug_bounds("settings-row-Azure DevOps").is_none(),
        "the bare-noun switch is gone"
    );

    let _ = std::fs::remove_dir_all(&home);
}

/// The page's filter. A term keeps the matching rows from every section and
/// drops the rest, starts ignoring case, clearing restores the page, and a term
/// that matches nothing draws the one quiet line instead of an empty page.
#[gpui_kit::gpui::test]
fn the_settings_filter_narrows_and_clears(cx: &mut TestAppContext) {
    let _home_guard = HOME_ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let home = std::env::temp_dir().join(format!(
        "warp-station-settings-filter-probe-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join(".warp")).unwrap();
    // SAFETY: process-global env; serialized against the sibling HOME probes
    unsafe {
        std::env::set_var("HOME", &home);
        #[cfg(windows)]
        std::env::set_var("USERPROFILE", &home);
        std::env::set_var("XDG_CONFIG_HOME", home.join(".config"));
    }
    let scratch = home.join(".warp").join("settings.json");
    std::fs::write(&scratch, r#"{"schema_version":1}"#).expect("scratch settings");

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        Store::with_settings(
            net_tx,
            std::sync::Arc::new(warp_station_core::settings::SettingsService::at(
                scratch.clone(),
            )),
        )
    });
    let handle = cx.open_window(
        gpui::size(gpui::px(1400.), gpui::px(2400.)),
        |window, cx| SettingsPage::new(store, window, cx),
    );
    let wcx = gpui::VisualTestContext::from_window(handle.into(), cx).into_mut();
    wcx.run_until_parked();
    wcx.update(|window, cx| drop(window.draw(cx)));

    // whatever the page's construction wrote, it is the baseline: no keystroke
    // below may touch it
    let opened = std::fs::read_to_string(&scratch).expect("saved settings");

    // General holds one row the term matches and two it does not
    assert!(wcx.debug_bounds("settings-row-Show tooltips").is_some());
    assert!(wcx.debug_bounds("settings-row-Start minimized").is_some());
    type_into(wcx, "settings-filter", "tooltips");
    assert!(
        wcx.debug_bounds("settings-row-Show tooltips").is_some(),
        "the filter keeps the matching row"
    );
    assert!(
        wcx.debug_bounds("settings-row-Start minimized").is_none(),
        "the filter drops the row its label does not contain the term in"
    );
    assert!(
        wcx.debug_bounds("settings-filter-clear").is_some(),
        "a non-empty filter carries its clear affordance"
    );

    // the term searches the whole page: the open section is General, and the
    // Azure row lives in Platforms, yet it must be findable from here
    type_into(wcx, "settings-filter", "azure");
    assert!(
        wcx.debug_bounds("settings-row-Enable Azure DevOps")
            .is_some(),
        "a term finds a row in a section the rail is not showing"
    );
    assert!(
        wcx.debug_bounds("settings-head-platforms").is_some(),
        "each surviving block names the section it came from"
    );

    // a child field is inert without the switch that masters it, so a term that
    // matches only the field keeps its switch above it
    type_into(wcx, "settings-filter", "profile");
    assert!(
        wcx.debug_bounds("settings-field-VS Code profile").is_some(),
        "the matching child field renders"
    );
    assert!(
        wcx.debug_bounds("settings-row-Enable VS Code").is_some(),
        "the switch that masters a surviving field comes with it"
    );
    assert!(
        wcx.debug_bounds("settings-field-VS Code executable")
            .is_none(),
        "the sibling field the term does not match stays out"
    );

    // a case-folded substring, not a prefix: the comparison ignores case
    type_into(wcx, "settings-filter", "TOOLTIPS");
    assert!(
        wcx.debug_bounds("settings-row-Show tooltips").is_some(),
        "the match ignores case"
    );

    // clearing restores the edition exactly as it was
    click(wcx, "settings-filter-clear");
    assert!(
        wcx.debug_bounds("settings-row-Start minimized").is_some()
            && wcx.debug_bounds("settings-row-Start at boot").is_some(),
        "clearing the filter restores the full section"
    );
    assert!(
        wcx.debug_bounds("settings-filter-clear").is_none(),
        "an empty filter has no clear affordance"
    );

    // a term no row contains draws the one quiet line, with no rows at all
    type_into(wcx, "settings-filter", "no such setting");
    assert!(
        wcx.debug_bounds("settings-empty").is_some(),
        "a term that matches nothing draws the empty line"
    );
    assert!(
        wcx.debug_bounds("settings-row-Start at boot").is_none()
            && wcx.debug_bounds("settings-row-Show tooltips").is_none(),
        "the empty line replaces the rows"
    );

    // Escape clears the term whose field has the keys, never the section
    click(wcx, "settings-filter");
    wcx.simulate_keystrokes("escape");
    wcx.run_until_parked();
    wcx.update(|window, cx| drop(window.draw(cx)));
    assert!(
        wcx.debug_bounds("settings-row-Start at boot").is_some(),
        "Escape clears a non-empty filter instead of leaving the page"
    );
    assert!(
        wcx.debug_bounds("settings-filter").is_some(),
        "the page is still up after Escape"
    );

    // the term is a view and nothing more: a whole session of filtering leaves
    // the settings file exactly as the page opened it
    assert_eq!(
        std::fs::read_to_string(&scratch).expect("saved settings"),
        opened,
        "typing in the filter never writes a setting"
    );

    let _ = std::fs::remove_dir_all(&home);
}

/// A control in a surviving row still autosaves while the filter is live: the
/// filter is a view, so the switch it kept must be the page's real listener and
/// write-through, not a copy.
#[gpui_kit::gpui::test]
fn a_filtered_row_still_autosaves(cx: &mut TestAppContext) {
    let _home_guard = HOME_ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let home = std::env::temp_dir().join(format!(
        "warp-station-settings-filter-save-probe-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join(".warp")).unwrap();
    // SAFETY: process-global env; serialized against the sibling HOME probes
    unsafe {
        std::env::set_var("HOME", &home);
        #[cfg(windows)]
        std::env::set_var("USERPROFILE", &home);
        std::env::set_var("XDG_CONFIG_HOME", home.join(".config"));
    }
    let scratch = home.join(".warp").join("settings.json");
    std::fs::write(&scratch, r#"{"schema_version":1}"#).expect("scratch settings");

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        Store::with_settings(
            net_tx,
            std::sync::Arc::new(warp_station_core::settings::SettingsService::at(
                scratch.clone(),
            )),
        )
    });
    let handle = cx.open_window(
        gpui::size(gpui::px(1400.), gpui::px(2400.)),
        |window, cx| SettingsPage::new(store, window, cx),
    );
    let wcx = gpui::VisualTestContext::from_window(handle.into(), cx).into_mut();
    wcx.run_until_parked();
    wcx.update(|window, cx| drop(window.draw(cx)));

    type_into(wcx, "settings-filter", "tooltips");
    let row = wcx
        .debug_bounds("settings-row-Show tooltips")
        .expect("the surviving switch row is on screen");
    wcx.simulate_click(
        gpui::point(row.right() - gpui::px(20.), row.center().y),
        gpui::Modifiers::default(),
    );
    wcx.run_until_parked();
    wcx.update(|window, cx| drop(window.draw(cx)));

    let json = std::fs::read_to_string(&scratch).expect("saved settings");
    assert!(
        json.contains("\"show_tooltips\": false"),
        "a surviving row's switch still autosaves while the filter is on (got {json})"
    );

    let _ = std::fs::remove_dir_all(&home);
}

/// Suite apps switches are activation of installed app packages: an absent
/// package hides its row, installing it brings the row back with the saved
/// preference, and removing it again keeps that preference for the reinstall.
#[gpui_kit::gpui::test]
fn suite_apps_rows_follow_installed_app_packages_and_keep_preferences(cx: &mut TestAppContext) {
    let _home_guard = HOME_ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let home = scratch_home("suite-apps");
    let scratch = home.join(".warp").join("settings.json");
    std::fs::write(
        &scratch,
        r#"{
            "schema_version": 1,
            "warp_notes": {"enable_warp_notes": false},
            "pomodoro": {"enable_pomodoro": false, "later_pomodoro": 7}
        }"#,
    )
    .expect("scratch settings");

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        Store::with_settings(
            net_tx,
            std::sync::Arc::new(warp_station_core::settings::SettingsService::at(
                scratch.clone(),
            )),
        )
    });
    let handle = cx.open_window(
        gpui::size(gpui::px(1400.), gpui::px(2600.)),
        |window, cx| SettingsPage::new(store.clone(), window, cx),
    );
    let mut wcx = gpui::VisualTestContext::from_window(handle.into(), cx);
    wcx.run_until_parked();
    wcx.update(|window, cx| drop(window.draw(cx)));
    click(&mut wcx, "settings-apps");

    // No app package is installed: no activation row and no child field.
    assert!(wcx.debug_bounds("settings-row-Enable warp-notes").is_none());
    assert!(
        wcx.debug_bounds("settings-field-Notes store path")
            .is_none()
    );
    assert!(wcx.debug_bounds("settings-row-Enable Pomodoro").is_none());
    assert!(
        wcx.debug_bounds("settings-row-Start SnapIt automatically")
            .is_none(),
        "SnapIt's auto-start is no longer a Suite apps row"
    );

    // Installing the app packages while Settings is open brings the rows back.
    register_app_package(&home, "app:warp-notes");
    register_app_package(&home, "app:companion");
    if cfg!(windows) {
        register_app_package(&home, "app:warp-snapit");
    }
    wcx.update_entity(&store, |s, cx| s.check_plugins(cx));
    wcx.run_until_parked();
    wcx.update(|window, cx| drop(window.draw(cx)));
    assert!(
        wcx.debug_bounds("settings-row-Enable warp-notes").is_some(),
        "the installed notes package brings its switch back"
    );
    assert!(
        wcx.debug_bounds("settings-field-Notes store path")
            .is_some(),
        "the notes field comes with its switch"
    );
    assert!(
        wcx.debug_bounds("settings-row-Enable Companion").is_none(),
        "an unrelated app package never brings a Suite apps row"
    );
    assert!(
        wcx.debug_bounds("settings-row-Start SnapIt automatically")
            .is_none(),
        "installing the SnapIt app package never brings the retired row back"
    );
    assert_eq!(
        settings_json(&scratch)["pomodoro"]["later_pomodoro"],
        7,
        "opening and refreshing never rewrites the old Pomodoro value"
    );

    // The saved-off notes preference is what the switch shows: flipping it
    // turns notes on and writes only the activation flag.
    let notes = wcx
        .debug_bounds("switch-Enable warp-notes")
        .expect("notes switch");
    wcx.simulate_click(notes.center(), gpui::Modifiers::default());
    wcx.run_until_parked();
    wcx.update(|window, cx| drop(window.draw(cx)));
    assert_eq!(
        settings_json(&scratch)["warp_notes"]["enable_warp_notes"],
        true
    );

    // Removing the package hides the row and keeps the preference.
    remove_app_package(&home, "app:warp-notes");
    wcx.update_entity(&store, |s, cx| s.check_plugins(cx));
    wcx.run_until_parked();
    wcx.update(|window, cx| drop(window.draw(cx)));
    assert!(wcx.debug_bounds("settings-row-Enable warp-notes").is_none());
    assert!(
        wcx.debug_bounds("settings-field-Notes store path")
            .is_none()
    );
    assert_eq!(
        settings_json(&scratch)["warp_notes"]["enable_warp_notes"],
        true,
        "removing the app package never clears the activation preference"
    );

    // Reinstalling reapplies it: the switch is checked, so flipping it turns
    // notes off.
    register_app_package(&home, "app:warp-notes");
    wcx.update_entity(&store, |s, cx| s.check_plugins(cx));
    wcx.run_until_parked();
    wcx.update(|window, cx| drop(window.draw(cx)));
    assert!(wcx.debug_bounds("settings-row-Enable warp-notes").is_some());
    let notes = wcx
        .debug_bounds("switch-Enable warp-notes")
        .expect("reinstalled notes switch");
    wcx.simulate_click(notes.center(), gpui::Modifiers::default());
    wcx.run_until_parked();
    wcx.update(|window, cx| drop(window.draw(cx)));
    assert_eq!(
        settings_json(&scratch)["warp_notes"]["enable_warp_notes"],
        false,
        "the remembered preference was the switch's starting state"
    );
    assert_eq!(
        settings_json(&scratch)["pomodoro"]["enable_pomodoro"],
        false,
        "the legacy Pomodoro preference stays untouched"
    );
    assert_eq!(settings_json(&scratch)["pomodoro"]["later_pomodoro"], 7);

    let _ = std::fs::remove_dir_all(&home);
}

/// The first-party `plugin:pomodoro` is a native package with a Plugins row
/// and activation switch: the legacy `pomodoro.enable_pomodoro` value seeds
/// the switch until the user chooses, the switch writes
/// `plugins.enabled.pomodoro` and preserves the old flag, a broken library
/// blocks activation with its reason, and Installer remove/reinstall keeps the
/// stored choice.
#[gpui_kit::gpui::test]
fn first_party_pomodoro_is_managed_from_plugins_and_migrates_the_legacy_setting(
    cx: &mut TestAppContext,
) {
    let _home_guard = HOME_ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let home = scratch_home("pomodoro-plugins");
    common::install_native_plugin_package_with_manifest(
        &home,
        "pomodoro",
        "Pomodoro",
        "Focus timer",
        "2.0.0",
        common::native_fixture_library(),
    );
    let scratch = home.join(".warp").join("settings.json");
    std::fs::write(
        &scratch,
        r#"{
            "schema_version": 1,
            "pomodoro": {"enable_pomodoro": false, "later_pomodoro": 7}
        }"#,
    )
    .expect("scratch settings");

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        Store::with_settings(
            net_tx,
            std::sync::Arc::new(warp_station_core::settings::SettingsService::at(
                scratch.clone(),
            )),
        )
    });
    let handle = cx.open_window(
        gpui::size(gpui::px(1400.), gpui::px(2600.)),
        |window, cx| SettingsPage::new(store.clone(), window, cx),
    );
    let mut wcx = gpui::VisualTestContext::from_window(handle.into(), cx);
    wcx.run_until_parked();
    wcx.update(|window, cx| drop(window.draw(cx)));
    click(&mut wcx, "settings-apps");
    assert!(
        wcx.debug_bounds("settings-row-Enable Pomodoro").is_none(),
        "the removed Suite apps row never returns"
    );
    click(&mut wcx, "settings-plugins");

    assert!(
        wcx.debug_bounds("settings-row-plugin-pomodoro").is_some(),
        "the installed first-party native plugin is listed in Plugins"
    );
    assert!(
        wcx.debug_bounds("switch-Enable Pomodoro").is_some(),
        "the first-party plugin has an activation switch"
    );
    assert!(
        wcx.update_entity(&store, |s, _| s
            .installed_plugin("pomodoro")
            .is_some_and(|view| !view.enabled && !view.is_active())),
        "the legacy off preference seeds the switch off"
    );

    // Flipping the switch migrates the choice into plugins.enabled and keeps
    // the legacy field and unknown neighbours untouched.
    click(&mut wcx, "switch-Enable Pomodoro");
    wcx.run_until_parked();
    wcx.update(|window, cx| drop(window.draw(cx)));
    let saved = settings_json(&scratch);
    assert_eq!(saved["plugins"]["enabled"]["pomodoro"], true);
    assert_eq!(
        saved["pomodoro"]["enable_pomodoro"], false,
        "the legacy preference stays preserved"
    );
    assert_eq!(saved["pomodoro"]["later_pomodoro"], 7);
    assert!(
        wcx.update_entity(&store, |s, _| s
            .installed_plugin("pomodoro")
            .is_some_and(|view| view.enabled && view.is_active())),
        "the switch activates the first-party native plugin"
    );

    // A broken native package keeps its row and shows the block reason.
    let library = home
        .join(".warp")
        .join("station")
        .join("plugins")
        .join("pomodoro")
        .join("lib")
        .join(format!(
            "{}warp_native_fixture{}",
            std::env::consts::DLL_PREFIX,
            std::env::consts::DLL_SUFFIX
        ));
    std::fs::remove_file(&library).expect("remove the installed native library");
    wcx.update_entity(&store, |s, cx| s.check_plugins(cx));
    wcx.run_until_parked();
    wcx.update(|window, cx| drop(window.draw(cx)));
    assert!(
        wcx.debug_bounds("settings-row-plugin-pomodoro").is_some(),
        "the installed plugin still has its row while its library is missing"
    );
    let reason = wcx
        .update_entity(&store, |s, _| {
            s.installed_plugin("pomodoro")
                .and_then(|view| view.reason().map(str::to_string))
        })
        .expect("the missing library blocks activation");
    assert!(
        reason.contains("library") && reason.contains("missing"),
        "{reason}"
    );

    // Restoring the package contents reactivates the remembered choice.
    common::install_native_plugin_package_with_manifest(
        &home,
        "pomodoro",
        "Pomodoro",
        "Focus timer",
        "2.0.0",
        common::native_fixture_library(),
    );
    wcx.update_entity(&store, |s, cx| s.check_plugins(cx));
    wcx.run_until_parked();
    wcx.update(|window, cx| drop(window.draw(cx)));
    assert!(
        wcx.update_entity(&store, |s, _| s
            .installed_plugin("pomodoro")
            .is_some_and(|view| view.is_active())),
        "the restored package reopens activation with the saved choice"
    );

    // Removing the plugin package removes its row; the activation preference
    // survives and is applied when the package returns.
    common::remove_native_plugin_package(&home, "pomodoro");
    wcx.update_entity(&store, |s, cx| s.check_plugins(cx));
    wcx.run_until_parked();
    wcx.update(|window, cx| drop(window.draw(cx)));
    assert!(
        wcx.debug_bounds("settings-row-plugin-pomodoro").is_none(),
        "a removed plugin package leaves Plugins"
    );
    assert_eq!(
        settings_json(&scratch)["plugins"]["enabled"]["pomodoro"],
        true,
        "the activation choice survives package removal"
    );

    common::install_native_plugin_package_with_manifest(
        &home,
        "pomodoro",
        "Pomodoro",
        "Focus timer",
        "2.0.0",
        common::native_fixture_library(),
    );
    wcx.update_entity(&store, |s, cx| s.check_plugins(cx));
    wcx.run_until_parked();
    wcx.update(|window, cx| drop(window.draw(cx)));
    assert!(
        wcx.debug_bounds("settings-row-plugin-pomodoro").is_some(),
        "reinstalling the package brings its row back"
    );
    assert!(
        wcx.update_entity(&store, |s, _| s
            .installed_plugin("pomodoro")
            .is_some_and(|view| view.is_active())),
        "the remembered activation is applied on reinstall"
    );
    wcx.update_entity(&store, |s, _| s.shutdown_plugins());
    let _ = std::fs::remove_dir_all(&home);
}

/// The Settings page's bulk save rebuilds its own sections, but never the
/// plugin activation map: an unrelated edit must leave plugins.enabled and the
/// legacy/unknown fields exactly as they were. An installed active plugin
/// stays active across that save.
#[gpui_kit::gpui::test]
fn settings_bulk_save_does_not_clobber_plugin_activation_or_unknown_fields(
    cx: &mut TestAppContext,
) {
    let _home_guard = HOME_ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let home = scratch_home("bulk-save-plugins");
    write_installed_plugin(&home, "demo", "Demo Plugin", "1.0.0", &[]);
    let scratch = home.join(".warp").join("settings.json");
    std::fs::write(
        &scratch,
        r#"{
            "schema_version": 1,
            "general": {"show_tooltips": true},
            "plugins": {
                "enabled": {"demo": true},
                "installed": ["legacy-plugin"],
                "later_flag": true
            },
            "pomodoro": {"enable_pomodoro": false, "later_pomodoro": 7},
            "future_section": {"flag": true}
        }"#,
    )
    .expect("scratch settings");

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        Store::with_settings(
            net_tx,
            std::sync::Arc::new(warp_station_core::settings::SettingsService::at(
                scratch.clone(),
            )),
        )
    });
    let handle = cx.open_window(
        gpui::size(gpui::px(1400.), gpui::px(2600.)),
        |window, cx| SettingsPage::new(store.clone(), window, cx),
    );
    let mut wcx = gpui::VisualTestContext::from_window(handle.into(), cx);
    wcx.run_until_parked();
    wcx.update(|window, cx| drop(window.draw(cx)));
    assert!(
        wcx.update_entity(&store, |s, _| s
            .installed_plugin("demo")
            .is_some_and(|view| view.is_active())),
        "the fixture plugin is active before the save"
    );

    // Flip a General switch: the page writes the whole graph.
    let tooltips = wcx
        .debug_bounds("switch-Show tooltips")
        .expect("Show tooltips switch");
    wcx.simulate_click(tooltips.center(), gpui::Modifiers::default());
    wcx.run_until_parked();
    wcx.update(|window, cx| drop(window.draw(cx)));

    let saved = settings_json(&scratch);
    assert_eq!(saved["general"]["show_tooltips"], false);
    assert_eq!(
        saved["plugins"]["enabled"]["demo"], true,
        "the bulk save leaves plugin activation alone"
    );
    assert_eq!(saved["plugins"]["later_flag"], true);
    assert_eq!(saved["plugins"]["installed"][0], "legacy-plugin");
    assert_eq!(saved["pomodoro"]["enable_pomodoro"], false);
    assert_eq!(saved["pomodoro"]["later_pomodoro"], 7);
    assert_eq!(saved["future_section"]["flag"], true);
    assert_eq!(saved["schema_version"], 1);
    assert!(
        wcx.update_entity(&store, |s, _| s
            .installed_plugin("demo")
            .is_some_and(|view| view.is_active())),
        "the plugin stays active across the unrelated save"
    );

    let _ = std::fs::remove_dir_all(&home);
}

/// Add plugin keeps the path field + Browse + Add flow: a bad folder shows an
/// inline error and writes nothing; the folder picker fills the field and Add
/// installs the package through the shared registry, activates it and shows
/// its row. There is no Remove control.
#[gpui_kit::gpui::test]
fn add_plugin_installs_a_picked_local_plugin_and_shows_errors_inline(cx: &mut TestAppContext) {
    let _home_guard = HOME_ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let home = scratch_home("add-plugin-ui");
    let scratch = home.join(".warp").join("settings.json");
    std::fs::write(&scratch, r#"{"schema_version": 1}"#).expect("scratch settings");
    let invalid = home.join("not-a-plugin");
    std::fs::create_dir_all(&invalid).expect("invalid source folder");
    let source = write_plugin_source(&home, "local-ui", "Local UI", "1.0.0");

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        Store::with_settings(
            net_tx,
            std::sync::Arc::new(warp_station_core::settings::SettingsService::at(
                scratch.clone(),
            )),
        )
    });
    let handle = cx.open_window(
        gpui::size(gpui::px(1400.), gpui::px(2600.)),
        |window, cx| SettingsPage::new(store.clone(), window, cx),
    );
    let mut wcx = gpui::VisualTestContext::from_window(handle.into(), cx);
    wcx.run_until_parked();
    wcx.update(|window, cx| drop(window.draw(cx)));
    click(&mut wcx, "settings-plugins");
    assert!(
        wcx.debug_bounds("settings-field-Plugin folder").is_some(),
        "the Add plugin path field renders"
    );
    assert!(wcx.debug_bounds("plugin-browse").is_some());
    assert!(wcx.debug_bounds("plugin-add").is_some());
    assert!(
        wcx.debug_bounds("settings-row-Add plugin").is_some(),
        "the Add plugin area is its own row"
    );

    type_into(
        &mut wcx,
        "settings-field-Plugin folder",
        &invalid.to_string_lossy(),
    );
    click(&mut wcx, "plugin-add");
    assert!(
        wcx.debug_bounds("settings-plugin-error").is_some(),
        "a folder without plugin.json reports an inline error"
    );
    assert!(
        has_label_containing(&mut wcx, "plugin.json"),
        "the error names what is missing: {:?}",
        page_labels(&mut wcx)
    );
    assert!(
        PackageRegistry::open()
            .load()
            .expect("registry loads")
            .installed_packages()
            .next()
            .is_none(),
        "a failed add writes no package record"
    );
    assert!(
        !home
            .join(".warp")
            .join("station")
            .join("plugins")
            .join("not-a-plugin")
            .exists()
    );
    assert_eq!(
        settings_json(&scratch)["plugins"]["enabled"]["local-ui"],
        serde_json::Value::Null,
        "a failed add writes no activation"
    );
    assert!(
        !wcx.update_entity(&store, |s, _| s.installed_plugin("local-ui").is_some()),
        "a failed add lists nothing"
    );

    // Browse uses the platform folder picker, like the other app dialogs.
    click(&mut wcx, "plugin-browse");
    assert!(wcx.did_prompt_for_paths(), "Browse opens the folder picker");
    wcx.simulate_path_prompt_response(|options| {
        assert!(options.directories, "the picker selects folders");
        assert!(!options.files, "the picker does not select files");
        assert!(!options.multiple, "one plugin folder at a time");
        Some(vec![source.clone()])
    });
    wcx.run_until_parked();
    wcx.update(|window, cx| drop(window.draw(cx)));
    click(&mut wcx, "plugin-add");

    let registry = PackageRegistry::open().load().expect("registry loads");
    let record = registry
        .installed(&PackageId::plugin("local-ui").expect("plugin id"))
        .expect("Add plugin registers a local-plugin package");
    match &record.source {
        PackageSource::LocalPlugin { folder } => {
            assert_eq!(
                folder,
                &source.canonicalize().expect("canonical source"),
                "the record keeps the picked source folder"
            );
        }
        other => panic!("expected a local-plugin source, got {other:?}"),
    }
    assert!(
        home.join(".warp")
            .join("station")
            .join("plugins")
            .join("local-ui")
            .join("plugin.json")
            .is_file(),
        "the package is copied under the Station plugin root"
    );
    assert!(
        wcx.update_entity(&store, |s, _| s
            .installed_plugin("local-ui")
            .is_some_and(|view| view.is_active())),
        "Add plugin activates the new package"
    );
    assert_eq!(
        settings_json(&scratch)["plugins"]["enabled"]["local-ui"],
        true
    );
    assert!(
        wcx.debug_bounds("settings-plugin-error").is_none(),
        "a successful add clears the inline error"
    );
    assert!(
        wcx.debug_bounds(Box::leak(
            "settings-row-plugin-local-ui".to_string().into_boxed_str()
        ))
        .is_some(),
        "the new plugin's row appears"
    );
    assert!(
        !wcx.update(|window, _| {
            use gpui_kit::test::TestQueryExt as _;
            window
                .elements()
                .into_iter()
                .filter_map(|element| element.label().map(str::to_string))
                .any(|label| label == "Remove")
        }),
        "Plugins offers no Remove control"
    );

    wcx.update_entity(&store, |s, _| s.shutdown_plugins());
    let _ = std::fs::remove_dir_all(&home);
}

/// Replace the filter's text: focus the field, select what it holds, and type.
/// A fresh term must never read as an edit of the previous one.
fn type_into(cx: &mut gpui::VisualTestContext, selector: &'static str, text: &str) {
    click(cx, selector);
    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input(text);
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
}

/// The Azure PAT is a credential, so its field draws dots: select-all and
/// copy must not put the token on the clipboard, and the row must still save
/// what was typed. Before this the field was a plain `InputState` — the
/// Clipboard password field next door was already masked, but the PAT was
/// shoulder-surfable on the settings page.
#[gpui_kit::gpui::test]
fn the_azure_pat_field_is_masked(cx: &mut TestAppContext) {
    let _home_guard = HOME_ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let home = std::env::temp_dir().join(format!(
        "warp-station-settings-pat-mask-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join(".warp")).unwrap();
    // SAFETY: process-global env; serialized against the sibling HOME probes
    unsafe {
        std::env::set_var("HOME", &home);
        #[cfg(windows)]
        std::env::set_var("USERPROFILE", &home);
        std::env::set_var("XDG_CONFIG_HOME", home.join(".config"));
    }

    let scratch = home.join(".warp").join("settings.json");
    std::fs::write(&scratch, r#"{"schema_version":1}"#).expect("scratch settings");

    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        Store::with_settings(
            net_tx,
            std::sync::Arc::new(warp_station_core::settings::SettingsService::at(
                scratch.clone(),
            )),
        )
    });
    let handle = cx.open_window(
        gpui::size(gpui::px(1400.), gpui::px(3000.)),
        |window, cx| SettingsPage::new(store.clone(), window, cx),
    );
    let mut wcx = gpui::VisualTestContext::from_window(handle.into(), cx);
    wcx.run_until_parked();
    wcx.update(|window, cx| drop(window.draw(cx)));
    click(&mut wcx, "settings-platforms");
    wcx.update(|window, cx| drop(window.draw(cx)));

    let pat = wcx
        .debug_bounds("settings-field-Azure DevOps PAT")
        .expect("the PAT field is in Platforms");
    wcx.simulate_click(pat.center(), gpui::Modifiers::default());
    wcx.run_until_parked();
    wcx.simulate_input("secret-pat-value");
    wcx.executor()
        .advance_clock(std::time::Duration::from_millis(700));
    wcx.run_until_parked();
    wcx.update(|window, cx| drop(window.draw(cx)));

    // the value still saves: masking is a draw rule, not a data rule
    let saved = std::fs::read_to_string(&scratch).unwrap_or_default();
    assert!(
        saved.contains("secret-pat-value"),
        "the masked field still persists its value (got {saved})"
    );

    // select-all + copy must not hand the token to the clipboard
    wcx.simulate_keystrokes("ctrl-a ctrl-c");
    wcx.run_until_parked();
    let copied = wcx
        .read_from_clipboard()
        .and_then(|item| item.text())
        .unwrap_or_default();
    assert!(
        !copied.contains("secret-pat-value"),
        "a masked PAT field never puts its token on the clipboard (got {copied:?})"
    );

    let _ = std::fs::remove_dir_all(&home);
}

/// The five first-party tool plugins are listed in Plugins and enabled by
/// default on a clean settings file; the retired tool sections stay absent
/// from the file and the plugin data directories get no seed.
#[gpui_kit::gpui::test]
fn clean_install_lists_all_five_tool_plugins_enabled_and_writes_no_legacy_sections(
    cx: &mut TestAppContext,
) {
    let _home_guard = HOME_ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let home = scratch_home("tools-clean-install");
    for (id, name) in [
        ("formatters", "Formatters"),
        ("clipboard-password", "Clipboard Password"),
        ("nuget-local", "NuGet Package Manager"),
        ("snapit", "SnapIt"),
        ("keep-awake", "Keep Awake"),
    ] {
        common::install_tool_plugin_package(
            &home,
            id,
            name,
            common::native_fixture_library(),
            serde_json::json!({}),
            &[],
        );
    }
    let scratch = home.join(".warp").join("settings.json");
    std::fs::write(&scratch, r#"{"schema_version":1}"#).expect("scratch settings");
    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        Store::with_settings(
            net_tx,
            std::sync::Arc::new(warp_station_core::settings::SettingsService::at(
                scratch.clone(),
            )),
        )
    });
    let handle = cx.open_window(
        gpui::size(gpui::px(1400.), gpui::px(2600.)),
        |window, cx| SettingsPage::new(store.clone(), window, cx),
    );
    let mut wcx = gpui::VisualTestContext::from_window(handle.into(), cx);
    wcx.run_until_parked();
    wcx.update(|window, cx| drop(window.draw(cx)));
    click(&mut wcx, "settings-plugins");

    for (id, name) in [
        ("formatters", "Formatters"),
        ("clipboard-password", "Clipboard Password"),
        ("nuget-local", "NuGet Package Manager"),
        ("snapit", "SnapIt"),
        ("keep-awake", "Keep Awake"),
    ] {
        assert!(
            wcx.debug_bounds(leaked(&format!("settings-row-plugin-{id}")))
                .is_some(),
            "the {id} tool plugin is listed in Plugins"
        );
        assert!(
            wcx.debug_bounds(leaked(&format!("switch-Enable {name}")))
                .is_some(),
            "the {id} tool plugin has an activation switch"
        );
        assert!(
            wcx.update_entity(&store, |s, _| {
                s.installed_plugin(id)
                    .is_some_and(|view| view.enabled && view.is_active())
            }),
            "the {id} tool plugin is enabled and active by default on a clean file"
        );
    }
    // A save after the clean start never grows the retired tool sections.
    wcx.update_entity(&store, |s, _| s.update_settings(|_| {}));
    let saved = settings_json(&scratch);
    for retired in ["nuget_local", "clipboard_password", "snapit", "keep_awake"] {
        assert!(
            saved.get(retired).is_none(),
            "a clean file does not gain `{retired}`: {saved}"
        );
    }
    for id in [
        "formatters",
        "clipboard-password",
        "nuget-local",
        "snapit",
        "keep-awake",
    ] {
        assert!(
            !home
                .join(".warp")
                .join("station")
                .join("plugin-data")
                .join(id)
                .join("settings.json")
                .exists(),
            "no legacy data means no seed file for {id}"
        );
    }
    wcx.update_entity(&store, |s, _| s.shutdown_plugins());
    let _ = std::fs::remove_dir_all(&home);
}

/// The retired tool sections feed activation fallback and first-activation
/// seeding: the old Clipboard Password / NuGet switches keep a clean upgrade
/// off, enabling them writes their own settings once and clears only the
/// consumed legacy data, and SnapIt / Keep Awake seed their state on the first
/// activation while their legacy data is never replayed over user edits.
#[gpui_kit::gpui::test]
fn legacy_tool_settings_fallback_activation_and_seed_the_plugins_once(cx: &mut TestAppContext) {
    let _home_guard = HOME_ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);
    let home = scratch_home("tools-legacy-seed");
    for (id, name) in [
        ("formatters", "Formatters"),
        ("clipboard-password", "Clipboard Password"),
        ("nuget-local", "NuGet Package Manager"),
        ("snapit", "SnapIt"),
        ("keep-awake", "Keep Awake"),
    ] {
        common::install_tool_plugin_package(
            &home,
            id,
            name,
            common::native_fixture_library(),
            serde_json::json!({}),
            &[],
        );
    }
    let scratch = home.join(".warp").join("settings.json");
    std::fs::write(
        &scratch,
        r#"{
            "schema_version": 1,
            "clipboard_password": {
                "enable_clipboard_password": false,
                "encrypted_password": "OnBhdDEyMw==",
                "later_clipboard": 1
            },
            "nuget_local": {
                "enable_nuget": false,
                "watch_folder": "/tmp/old-watches",
                "nuget_package_filter": "*.snupkg",
                "file_copy_delay_ms": 1234,
                "count_reset_interval_seconds": 30,
                "later_nuget": 2
            },
            "snapit": {"auto_start": true, "later_snapit": 3},
            "keep_awake": {"enabled": true, "later_keep_awake": 4}
        }"#,
    )
    .expect("scratch settings");
    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        Store::with_settings(
            net_tx,
            std::sync::Arc::new(warp_station_core::settings::SettingsService::at(
                scratch.clone(),
            )),
        )
    });
    let handle = cx.open_window(
        gpui::size(gpui::px(1400.), gpui::px(2600.)),
        |window, cx| SettingsPage::new(store.clone(), window, cx),
    );
    let mut wcx = gpui::VisualTestContext::from_window(handle.into(), cx);
    wcx.run_until_parked();
    wcx.update(|window, cx| drop(window.draw(cx)));
    click(&mut wcx, "settings-plugins");

    // Legacy switches keep Clipboard Password and NuGet off; the other three
    // are enabled by default. All five rows still exist.
    assert!(
        wcx.update_entity(&store, |s, _| {
            s.installed_plugin("clipboard-password")
                .is_some_and(|view| !view.enabled && !view.is_active())
                && s.installed_plugin("nuget-local")
                    .is_some_and(|view| !view.enabled && !view.is_active())
        }),
        "the legacy off switches keep Clipboard Password and NuGet inactive"
    );
    for id in ["formatters", "snapit", "keep-awake"] {
        assert!(
            wcx.update_entity(&store, |s, _| {
                s.installed_plugin(id)
                    .is_some_and(|view| view.enabled && view.is_active())
            }),
            "{id} is enabled by default regardless of the retired section"
        );
    }
    for id in [
        "formatters",
        "clipboard-password",
        "nuget-local",
        "snapit",
        "keep-awake",
    ] {
        assert!(
            wcx.debug_bounds(leaked(&format!("settings-row-plugin-{id}")))
                .is_some(),
            "{id} appears in Plugins"
        );
    }

    let data = |id: &str| {
        home.join(".warp")
            .join("station")
            .join("plugin-data")
            .join(id)
            .join("settings.json")
    };
    // First activation of SnapIt / Keep Awake seeded their own data from the
    // legacy sections and cleared only the consumed fields; unknown fields and
    // the sections themselves remain for the fallback.
    let snapit: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(data("snapit")).expect("snapit seed"))
            .expect("snapit seed json");
    assert_eq!(snapit["auto_start"], true);
    assert_eq!(snapit["schema_version"], 1);
    let keep_awake: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(data("keep-awake")).expect("keep-awake seed"),
    )
    .expect("keep-awake seed json");
    assert_eq!(keep_awake["enabled"], true);
    let after_seed = settings_json(&scratch);
    assert_eq!(after_seed["snapit"]["auto_start"], false);
    assert_eq!(after_seed["snapit"]["later_snapit"], 3);
    assert_eq!(after_seed["keep_awake"]["enabled"], false);
    assert_eq!(after_seed["keep_awake"]["later_keep_awake"], 4);
    // The disabled tools are not seeded; their legacy data stays untouched.
    assert!(!data("clipboard-password").exists());
    assert!(!data("nuget-local").exists());
    assert_eq!(
        after_seed["clipboard_password"]["encrypted_password"],
        "OnBhdDEyMw=="
    );
    assert_eq!(
        after_seed["nuget_local"]["watch_folder"],
        "/tmp/old-watches"
    );

    // Turning Clipboard Password on seeds its own document from the legacy
    // encoded password and clears the station-side copy (the activation bool
    // and unknown neighbours stay).
    click(&mut wcx, "switch-Enable Clipboard Password");
    wcx.run_until_parked();
    wcx.update(|window, cx| drop(window.draw(cx)));
    let seeded: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(data("clipboard-password")).expect("clipboard seed"),
    )
    .expect("clipboard seed json");
    assert_eq!(seeded["schema_version"], 1);
    assert_eq!(seeded["encoded_password"], "OnBhdDEyMw==");
    let after_clipboard = settings_json(&scratch);
    assert_eq!(
        after_clipboard["plugins"]["enabled"]["clipboard-password"],
        true
    );
    assert!(after_clipboard["clipboard_password"]["encrypted_password"].is_null());
    assert_eq!(
        after_clipboard["clipboard_password"]["enable_clipboard_password"], false,
        "the legacy switch value is preserved for the fallback"
    );
    assert_eq!(after_clipboard["clipboard_password"]["later_clipboard"], 1);

    // Turning NuGet on seeds its watch settings too and resets only the
    // consumed data fields.
    click(&mut wcx, "switch-Enable NuGet Package Manager");
    wcx.run_until_parked();
    wcx.update(|window, cx| drop(window.draw(cx)));
    let seeded_nuget: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(data("nuget-local")).expect("nuget seed"))
            .expect("nuget seed json");
    assert_eq!(seeded_nuget["schema_version"], 1);
    assert_eq!(seeded_nuget["watch_folder"], "/tmp/old-watches");
    assert_eq!(seeded_nuget["filter"], "*.snupkg");
    assert_eq!(seeded_nuget["file_copy_delay_ms"], 1234);
    assert_eq!(seeded_nuget["count_reset_interval_seconds"], 30);
    let after_nuget = settings_json(&scratch);
    assert_eq!(after_nuget["plugins"]["enabled"]["nuget-local"], true);
    assert!(after_nuget["nuget_local"]["watch_folder"].is_null());
    assert_eq!(
        after_nuget["nuget_local"]["nuget_package_filter"],
        "*.nupkg"
    );
    assert_eq!(after_nuget["nuget_local"]["file_copy_delay_ms"], 2000);
    assert_eq!(
        after_nuget["nuget_local"]["count_reset_interval_seconds"],
        60
    );
    assert_eq!(
        after_nuget["nuget_local"]["enable_nuget"], false,
        "the legacy NuGet switch value stays for the fallback"
    );
    assert_eq!(after_nuget["nuget_local"]["later_nuget"], 2);

    // Seeding happens once: a second activation never overwrites the plugin's
    // own document with a replayed legacy value.
    std::fs::write(
        data("clipboard-password"),
        r#"{"schema_version":1,"encoded_password":"Y3VzdG9t"}"#,
    )
    .expect("user-edited plugin document");
    wcx.update_entity(&store, |s, _| {
        s.update_settings(|settings| {
            if let Some(legacy) = settings.clipboard_password.as_mut() {
                legacy.encrypted_password = Some("bGVnYWN5".to_string());
            }
        });
    });
    click(&mut wcx, "switch-Enable Clipboard Password"); // disable
    wcx.run_until_parked();
    wcx.update(|window, cx| drop(window.draw(cx)));
    click(&mut wcx, "switch-Enable Clipboard Password"); // enable again
    wcx.run_until_parked();
    wcx.update(|window, cx| drop(window.draw(cx)));
    let kept: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(data("clipboard-password")).expect("clipboard document"),
    )
    .expect("clipboard document json");
    assert_eq!(
        kept["encoded_password"], "Y3VzdG9t",
        "an existing plugin document is never overwritten by a first-activation seed"
    );
    assert_eq!(
        settings_json(&scratch)["clipboard_password"]["encrypted_password"],
        "bGVnYWN5",
        "the unconsumed legacy value stays when the seed is skipped"
    );
    wcx.update_entity(&store, |s, _| s.shutdown_plugins());
    let _ = std::fs::remove_dir_all(&home);
}
