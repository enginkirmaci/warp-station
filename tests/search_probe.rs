//! Headless probe for the titlebar global search: a typed character with no
//! text input focused starts a fresh term there, Ctrl+F pulls the focus back
//! to the field (selecting the term so typing replaces it), and a focused
//! field keeps its own characters.

use gpui::{TestAppContext, prelude::*};
use std::path::PathBuf;
use warp_station::store::{GlobalSearchHit, Store};
use warp_station::ui::window::MainWindow;
use warp_station_core::code_search::CodeHit;
use warp_station_core::repo_store::RepoEntry;

/// A scratch HOME for the whole probe binary: the suite's app registry and any
/// other per-user file the window reads resolve there, never the developer's
/// `~/.warp`.
fn scratch_home() {
    static HOME: std::sync::Once = std::sync::Once::new();
    HOME.call_once(|| {
        let home =
            std::env::temp_dir().join(format!("warp-station-search-probe-{}", std::process::id()));
        std::fs::create_dir_all(home.join(".warp")).expect("scratch home");
        // SAFETY: process-global env; every probe here calls a scratch helper first.
        unsafe {
            std::env::set_var("HOME", &home);
            #[cfg(windows)]
            std::env::set_var("USERPROFILE", &home);
            std::env::set_var("XDG_CONFIG_HOME", home.join(".config"));
        };
    });
}

/// Scratch settings for one probe, keyed by the test's name, the pid and a
/// per-call counter so parallel probes never share a file. Arrangement state
/// (selection, open tabs, the archive toggle) persists now, so an unisolated
/// store would read the developer's live arrangement — the first-row probe
/// flaked on exactly that — and write test choices into the real
/// ~/.warp/settings.json.
fn scratch_service(name: &str) -> std::sync::Arc<warp_station_core::settings::SettingsService> {
    scratch_home();
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::SeqCst);
    let path = std::env::temp_dir().join(format!(
        "warp-station-probe-search-{name}-{}-{seq}.json",
        std::process::id()
    ));
    std::fs::write(&path, r#"{"schema_version":1}"#).expect("scratch settings");
    std::sync::Arc::new(warp_station_core::settings::SettingsService::at(path))
}

fn entry(name: &str, path: &str) -> RepoEntry {
    RepoEntry {
        name: name.into(),
        folder_path: PathBuf::from(path),
        solution_path: None,
        tags: Vec::new(),
        git_branch_name: Some("main".into()),
        git_modified_count: 3,
        git_to_push_count: 1,
        git_to_pull_count: 0,
        git_last_commit_at: None,
        git_last_fetch_at: None,
        git_has_remote: true,
        git_branch_published: true,
        git_status_loaded: true,
        github_pr_count: 0,
        github_issue_count: 0,
        azure_pull_count: 0,
        github_web_url: None,
        azure_work_item_count: 0,
    }
}

fn fake_store(cx: &mut TestAppContext) -> gpui::Entity<Store> {
    let (net_tx, _net_rx) = async_channel::unbounded();
    cx.new(|_cx| {
        let mut store = Store::with_settings(net_tx, scratch_service("search-fake_store"));
        // pin the flat layout: the developer's live settings must never
        // re-shape the probes' row math (the grouping probes seed their own
        // scratch-settings store)
        store.group_by_root = false;
        store.replace_repos(vec![
            entry("alpha", "/probe/alpha"),
            entry("beta", "/probe/beta"),
            entry("gamma", "/probe/gamma"),
        ]);
        store
    })
}

fn draw(cx: &mut gpui::VisualTestContext) {
    cx.update(|window, cx| drop(window.draw(cx)));
}

fn code_hit(repo: &str, rel: &str, line: u32, excerpt: &str, start: usize, end: usize) -> CodeHit {
    CodeHit {
        repo: repo.into(),
        rel_path: rel.into(),
        line,
        excerpt: excerpt.into(),
        match_start: start,
        match_end: end,
        abs_path: PathBuf::from(format!("/probe/{repo}/{rel}")),
    }
}

fn repo_hits(store: &gpui::Entity<Store>, cx: &gpui::TestAppContext) -> Vec<String> {
    cx.read_entity(store, |s, _| {
        s.global_search
            .iter()
            .filter_map(|hit| match hit {
                GlobalSearchHit::Repo { name, .. } => Some(name.clone()),
                GlobalSearchHit::Note { .. } => None,
            })
            .collect()
    })
}

#[gpui::test]
fn ctrl_k_opens_the_search_and_a_bare_letter_does_not(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let store = fake_store(cx);
    let store_handle = store.clone();
    let (_window_handle, cx) =
        cx.add_window_view(|window, cx| MainWindow::new(store_handle.clone(), window, cx));
    cx.run_until_parked();
    draw(cx);

    // plain letters belong to the row keymap: with the root focused, one with
    // no binding goes nowhere
    cx.simulate_input("x");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(200));
    cx.run_until_parked();
    draw(cx);
    assert!(
        cx.debug_bounds("search-popup").is_none(),
        "a bare letter does not start a search"
    );

    cx.simulate_keystrokes("ctrl-k");
    cx.simulate_input("a");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(200));
    cx.run_until_parked();
    draw(cx);
    assert_eq!(repo_hits(&store, cx), ["alpha", "beta", "gamma"]);
    assert!(
        cx.debug_bounds("search-popup").is_some(),
        "the results popup renders under the titlebar field"
    );

    // the field owns the focus now, so the rest of the word lands in it
    cx.simulate_input("lph");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(200));
    cx.run_until_parked();
    draw(cx);
    assert_eq!(repo_hits(&store, cx), ["alpha"]);

    // the term lives in the popup search only — the table keeps every row
    assert_eq!(cx.read_entity(&store, |s, _| s.projected.len()), 3);
}

#[gpui::test]
fn ctrl_f_selects_the_term_so_typing_replaces_it(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let store = fake_store(cx);
    let store_handle = store.clone();
    let (_window_handle, cx) =
        cx.add_window_view(|window, cx| MainWindow::new(store_handle.clone(), window, cx));
    cx.run_until_parked();
    draw(cx);

    cx.simulate_keystrokes("ctrl-k");
    cx.simulate_input("bet");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(200));
    cx.run_until_parked();
    draw(cx);
    assert_eq!(repo_hits(&store, cx), ["beta"]);

    // the field keeps the focus, so characters append to the term
    cx.simulate_input("x");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(200));
    cx.run_until_parked();
    draw(cx);
    assert_eq!(
        repo_hits(&store, cx),
        Vec::<String>::new(),
        "a focused field keeps its own characters"
    );

    // Ctrl+F selects the term, so typing replaces it instead of appending
    // (appending would leave "betxa" matching nothing)
    cx.simulate_keystrokes("ctrl-f");
    cx.simulate_input("a");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(200));
    cx.run_until_parked();
    draw(cx);
    assert_eq!(
        repo_hits(&store, cx),
        ["alpha", "beta", "gamma"],
        "typing after Ctrl+F must replace the selected term"
    );
}

/// The brand column (app name + notes + summary) and the right action group
/// share one fixed width — that is what keeps the search field centered, so
/// the summary pill moving into the titlebar must not unbalance the sides.
/// The pill renders only when the warp-agent door resolves, so the probe names
/// the test binary in a scratch app registry.
#[gpui::test]
fn titlebar_side_columns_stay_balanced(cx: &mut TestAppContext) {
    scratch_home();
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let exe = std::env::current_exe().expect("test binary path");
    let home = std::env::var_os("HOME").expect("scratch home");
    let registry = PathBuf::from(home).join(".warp").join("apps.json");
    std::fs::write(
        &registry,
        serde_json::json!({
            "schema_version": 1,
            "apps": { "warp-agent": exe }
        })
        .to_string(),
    )
    .expect("scratch registry");
    let json = r#"{"schema_version": 1, "opencode": {"enable_opencode": true}, "warp_agent": {"enable_warp_agent": true}}"#;
    let scratch = std::env::temp_dir().join(format!(
        "warp-station-probe-titlebar-{}.json",
        std::process::id()
    ));
    std::fs::write(&scratch, json).expect("scratch settings");
    let (net_tx, _net_rx) = async_channel::unbounded();
    let store = cx.new(|_cx| {
        let mut store = Store::with_settings(
            net_tx,
            std::sync::Arc::new(warp_station_core::settings::SettingsService::at(
                scratch.clone(),
            )),
        );
        store.replace_repos(vec![
            entry("alpha", "/probe/alpha"),
            entry("beta", "/probe/beta"),
            entry("gamma", "/probe/gamma"),
        ]);
        store
    });
    let _ = std::fs::remove_file(&scratch);
    let store_handle = store.clone();
    let (_window_handle, cx) =
        cx.add_window_view(|window, cx| MainWindow::new(store_handle.clone(), window, cx));
    cx.run_until_parked();
    draw(cx);

    // The requirement is the field's own centre, not a proxy: comparing the
    // brand column with the right cluster used to pass while the app links —
    // a fixed-width sibling between the two flexible columns — pushed the
    // field ~46px right of centre.
    let left = cx.debug_bounds("titlebar-left").expect("left column");
    let right = cx.debug_bounds("titlebar-right").expect("right group");
    assert!(
        (left.size.width - right.size.width).abs() < gpui::px(2.),
        "the flexible side columns must stay equal \
         (left {left:?} vs right {right:?})"
    );
    let field = cx
        .debug_bounds("global-search-field")
        .expect("search field");
    let window_centre = cx.update(|window, _| window.viewport_size().width) / 2.;
    let field_centre = field.origin.x + field.size.width / 2.;
    assert!(
        (field_centre - window_centre).abs() < gpui::px(2.),
        "the search field sits on the window's centre \
         (field centre {field_centre:?}, window centre {window_centre:?})"
    );
}

/// The whole titlebar must be a drag surface, not just the brand or the
/// spacer strips beside the search field. On Windows the SnapIt/Awake chips
/// widen both side columns until those flex spacers collapse to zero at the
/// default window size, which left the window with no titlebar drag region.
/// One full-width hitbox now covers the bar; the search field and buttons
/// occlude it, so they stay clickable.
#[gpui::test]
fn titlebar_bar_is_a_full_width_drag_surface(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let scratch = std::env::temp_dir().join(format!(
        "warp-station-probe-titlebar-drag-{}.json",
        std::process::id()
    ));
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
    let store_handle = store.clone();
    let handle = cx.open_window(gpui::size(gpui::px(1280.), gpui::px(820.)), |window, cx| {
        MainWindow::new(store_handle.clone(), window, cx)
    });
    let mut wcx = gpui::VisualTestContext::from_window(handle.into(), cx);
    wcx.run_until_parked();
    draw(&mut wcx);
    let _ = std::fs::remove_file(&scratch);

    let bar = wcx
        .debug_bounds("titlebar-drag")
        .expect("titlebar drag surface");
    assert_eq!(bar.origin, gpui::point(gpui::px(0.), gpui::px(0.)));
    assert_eq!(bar.size.width, gpui::px(1280.));
    assert_eq!(bar.size.height, gpui::px(warp_station::theme::titlebar_h()));
    // the controls ride above the drag hitbox and stay where they were
    for selector in [
        "titlebar-brand",
        "titlebar-right",
        "list-toggle",
        "notes-toggle",
    ] {
        let bounds = wcx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector} renders"));
        assert!(
            bounds.origin.x >= bar.origin.x
                && bounds.origin.x + bounds.size.width <= bar.origin.x + bar.size.width,
            "{selector} sits inside the drag surface"
        );
    }
}

/// The titlebar reads left to right: the app's own mark and name, the sibling
/// apps the family links to, then — across the search field — the list toggle
/// and the window controls. The links belong to the brand, not to the right
/// cluster: they say "these are the apps this window can open", so they sit
/// with the name that answers "which app is this".
#[gpui::test]
fn titlebar_orders_brand_apps_then_list_and_window_buttons(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    // scratch settings: the probe must not depend on the real file's
    // EnableNuget flag ({} = all defaults, NuGet on)
    let scratch = std::env::temp_dir().join(format!(
        "warp-station-probe-titlebar-{}.json",
        std::process::id()
    ));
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
    let store_handle = store.clone();
    let (_window_handle, cx) =
        cx.add_window_view(|window, cx| MainWindow::new(store_handle.clone(), window, cx));
    cx.run_until_parked();
    draw(cx);
    let _ = std::fs::remove_file(&scratch);

    let brand = cx.debug_bounds("titlebar-brand").expect("brand");
    let list = cx.debug_bounds("list-toggle").expect("list toggle");
    let notes = cx.debug_bounds("notes-toggle").expect("notes button");
    let agent = cx.debug_bounds("agent-toggle").expect("agent button");
    // Rule R4 of the family title bars hides the minimize control on Hyprland,
    // so the cluster is anchored on `zoom` — the control that is always drawn
    // where the window can be maximized. Anchoring on minimize made this
    // assertion depend on the session the probe happened to run in.
    let window_control = cx
        .debug_bounds("zoom")
        .or_else(|| cx.debug_bounds("close-window"))
        .expect("a window control");

    assert!(
        brand.right() <= agent.origin.x,
        "the apps follow the brand ({brand:?} vs {agent:?})"
    );
    // Suite order, which the owner fixed as agent-then-notes so the family row
    // reads the same in all five windows. Station used to draw notes first.
    assert!(
        agent.right() <= notes.origin.x,
        "the apps keep suite order ({agent:?} vs {notes:?})"
    );
    assert!(
        notes.right() <= list.origin.x,
        "the right cluster starts after the apps ({notes:?} vs {list:?})"
    );
    assert!(
        list.right() <= window_control.origin.x,
        "the list toggle sits left of the window controls ({list:?} vs {window_control:?})"
    );
}

/// The popup's code section: ripgrep hits hand-set on the store render as
/// "code" rows after the repo/note rows, under one shared 12-row budget.
#[gpui::test]
fn code_rows_render_below_repo_rows_under_the_shared_cap(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let store = fake_store(cx);
    let store_handle = store.clone();
    let (_window_handle, cx) =
        cx.add_window_view(|window, cx| MainWindow::new(store_handle.clone(), window, cx));
    cx.run_until_parked();
    draw(cx);

    // a 3-character term (the code sweep's lower gate) that matches one repo;
    // the debounced run also dispatches the ripgrep sweep when rg resolves
    cx.simulate_keystrokes("ctrl-k");
    cx.simulate_input("alp");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(200));
    cx.run_until_parked();
    draw(cx);
    assert_eq!(repo_hits(&store, cx), ["alpha"]);

    // hand-set the sweep's answer: 14 code hits so the shared cap bites
    // (1 repo row + 11 code rows = 12), and settle the searching hint
    let hits: Vec<CodeHit> = (0..14)
        .map(|i| {
            code_hit(
                "alpha",
                &format!("src/file{i}.rs"),
                i + 1,
                "let needle = 1;",
                4,
                10,
            )
        })
        .collect();
    store.update(cx, |s, cx| {
        s.code_search_hits = hits;
        s.code_searching = false;
        cx.notify();
    });
    draw(cx);

    assert!(
        cx.debug_bounds("search-hit-0").is_some(),
        "the repo row still renders above the code rows"
    );
    for i in 0..11 {
        // debug_bounds wants a 'static str; the loop is bounded so a leak is fine
        let selector: &'static str = Box::leak(format!("search-code-hit-{i}").into_boxed_str());
        assert!(cx.debug_bounds(selector).is_some(), "code row {i} renders");
    }
    assert!(
        cx.debug_bounds("search-code-hit-11").is_none(),
        "the popup's 12-row budget caps the code section"
    );
}

/// The generation guard: a settled sweep answers only its own dispatch. A
/// stale generation (a newer keystroke superseded it) drops silently; the
/// current one applies and settles the searching hint.
#[gpui::test]
fn stale_code_search_results_drop_and_current_apply(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let store = fake_store(cx);
    let hits = vec![code_hit("alpha", "src/lib.rs", 7, "let needle = 1;", 4, 10)];

    // the store's code generation starts at 0 and a sweep is in flight;
    // anything other than 0 answering back is a superseded run
    store.update(cx, |s, cx| {
        s.code_searching = true;
        cx.notify();
    });
    store.update(cx, |s, cx| {
        s.on_net_event(
            warp_station::net::UiEvent::CodeSearchSettled {
                generation: 9,
                hits: hits.clone(),
            },
            cx,
        );
    });
    let (applied, searching) = cx.read_entity(&store, |s, _| {
        (s.code_search_hits.is_empty(), s.code_searching)
    });
    assert!(applied, "a stale sweep must not land");
    assert!(searching, "the in-flight hint survives a stale settle");

    store.update(cx, |s, cx| {
        s.on_net_event(
            warp_station::net::UiEvent::CodeSearchSettled {
                generation: 0,
                hits: hits.clone(),
            },
            cx,
        );
    });
    let (applied, searching) =
        cx.read_entity(&store, |s, _| (s.code_search_hits.len(), s.code_searching));
    assert_eq!(applied, 1, "the current generation's sweep lands");
    assert!(!searching, "applying the settle clears the searching hint");
}

/// The launch decision for an activated code hit is pure: a resolvable
/// executable plans the VS Code `--goto` launch (profile included), an
/// unresolvable one plans the system-default fallback. No spawn here.
#[test]
fn code_open_plan_picks_vscode_or_fallback() {
    use warp_station_core::terminal::{CodeOpenPlan, plan_code_open};

    let missing = plan_code_open(
        "/probe/alpha/src/lib.rs",
        42,
        "warp-station-definitely-missing-binary",
        "",
    );
    assert_eq!(
        missing,
        CodeOpenPlan::SystemDefault {
            file: "/probe/alpha/src/lib.rs".into()
        },
        "an unresolvable executable falls back to the system default"
    );

    // an existing absolute path (this test binary) plans the VS Code launch
    let exe = std::env::current_exe().expect("test binary path");
    let plan = plan_code_open(
        "/probe/alpha/src/lib.rs",
        42,
        &exe.to_string_lossy(),
        "rust",
    );
    assert_eq!(
        plan,
        CodeOpenPlan::VsCode {
            executable: exe,
            profile: "rust".into(),
            file: "/probe/alpha/src/lib.rs".into(),
            line: 42,
        },
        "a resolvable executable plans the file:line launch with the profile"
    );
}

/// The popup answers the keyboard: a term's rows are walkable with `↑`/`↓`
/// (the cursor stops at the ends), `Enter` opens the row under it, and
/// `Ctrl`+`Enter` opens a repository hit as its own tab instead of a preview.
/// Before this the only way into a hit was the pointer.
#[gpui::test]
fn the_popup_rows_walk_with_the_arrows_and_open_on_enter(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let store = fake_store(cx);
    let store_handle = store.clone();
    let (_window_handle, cx) =
        cx.add_window_view(|window, cx| MainWindow::new(store_handle.clone(), window, cx));
    cx.run_until_parked();
    draw(cx);

    cx.simulate_keystrokes("ctrl-k");
    cx.simulate_input("a");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(200));
    cx.run_until_parked();
    draw(cx);
    assert_eq!(repo_hits(&store, cx), ["alpha", "beta", "gamma"]);

    // the first row is the cursor's start, and it is drawn as the live one
    assert!(
        cx.debug_bounds("search-cursor-0").is_some(),
        "the popup starts with the keyboard cursor on its first row"
    );

    // ↓ walks the cursor down one row without opening anything: the row that
    // carries the highlight is the second one now, and the store's selection
    // has not moved with it
    let before = cx.read_entity(&store, |s, _| s.selected_repo.clone());
    cx.simulate_keystrokes("down");
    draw(cx);
    assert_eq!(
        cx.read_entity(&store, |s, _| s.selected_repo.clone()),
        before,
        "moving the cursor opens nothing"
    );
    assert!(
        cx.debug_bounds("search-cursor-1").is_some(),
        "↓ steps the cursor to the second row"
    );

    cx.simulate_keystrokes("enter");
    draw(cx);
    assert_eq!(
        cx.read_entity(&store, |s, _| s.selected_repo.clone())
            .as_deref(),
        Some("/probe/beta"),
        "Enter opens the row the cursor sits on"
    );
    assert!(
        cx.debug_bounds("search-popup").is_none(),
        "opening a hit clears the term and takes the popup down"
    );
}

/// `↑` at the first row and `↓` at the last one stay put instead of wrapping,
/// like every other list in the app.
#[gpui::test]
fn the_popup_cursor_stops_at_the_ends(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let store = fake_store(cx);
    let store_handle = store.clone();
    let (_window_handle, cx) =
        cx.add_window_view(|window, cx| MainWindow::new(store_handle.clone(), window, cx));
    cx.run_until_parked();
    draw(cx);

    cx.simulate_keystrokes("ctrl-k");
    cx.simulate_input("a");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(200));
    cx.run_until_parked();
    draw(cx);

    // ↑ on the first row is a no-op: Enter still opens alpha
    cx.simulate_keystrokes("up");
    draw(cx);
    cx.simulate_keystrokes("enter");
    draw(cx);
    assert_eq!(
        cx.read_entity(&store, |s, _| s.selected_repo.clone())
            .as_deref(),
        Some("/probe/alpha"),
        "↑ past the first row keeps the cursor on it"
    );
}

/// `Ctrl`+`Enter` on a repository hit gives it a tab of its own — the same
/// thing a double click on the row does — instead of a preview selection.
#[gpui::test]
fn ctrl_enter_opens_a_repository_hit_in_a_tab(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let store = fake_store(cx);
    let store_handle = store.clone();
    let (_window_handle, cx) =
        cx.add_window_view(|window, cx| MainWindow::new(store_handle.clone(), window, cx));
    cx.run_until_parked();
    draw(cx);

    cx.simulate_keystrokes("ctrl-k");
    cx.simulate_input("gam");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(200));
    cx.run_until_parked();
    draw(cx);
    assert_eq!(repo_hits(&store, cx), ["gamma"]);

    cx.simulate_keystrokes("ctrl-enter");
    draw(cx);
    let tabs = cx.read_entity(&store, |s, _| {
        s.repo_tabs
            .iter()
            .map(|tab| tab.folder.clone())
            .collect::<Vec<_>>()
    });
    assert!(
        tabs.iter().any(|folder| folder == "/probe/gamma"),
        "Ctrl+Enter gives the hit its own tab: {tabs:?}"
    );
}

/// A focused field with no popup keeps every key: the capture listeners only
/// take the arrows while the results carry rows.
#[gpui::test]
fn a_quiet_search_field_keeps_its_arrows(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let store = fake_store(cx);
    let store_handle = store.clone();
    let (_window_handle, cx) =
        cx.add_window_view(|window, cx| MainWindow::new(store_handle.clone(), window, cx));
    cx.run_until_parked();
    draw(cx);

    // Ctrl+K with no term: the field owns the keys and nothing else does
    cx.simulate_keystrokes("ctrl-k");
    cx.simulate_keystrokes("down");
    draw(cx);
    assert!(
        cx.debug_bounds("search-popup").is_none(),
        "an empty term draws no popup, so the arrows stay with the field"
    );
    let before = cx.read_entity(&store, |s, _| s.selected_repo.clone());
    cx.simulate_keystrokes("up");
    draw(cx);
    assert_eq!(
        cx.read_entity(&store, |s, _| s.selected_repo.clone()),
        before,
        "a quiet field moves no list"
    );
}
