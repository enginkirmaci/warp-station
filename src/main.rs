//! Warp Station — the GPUI repository workbench.
// no console window behind the packaged Windows exe; debug builds keep it for logs
#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

use gpui::prelude::*;
use gpui::{App, Bounds, TitlebarOptions, WindowBounds, WindowOptions, px, size};
use gpui_platform::application;
use warp_station::{assets, logging, store::Store, theme, ui::window::MainWindow};

fn main() {
    // The support contract, before the hotkey payload and logging: `--version`
    // answers with the same line the About screen copies.
    if std::env::args_os().skip(1).any(|arg| {
        let arg = arg.to_string_lossy();
        arg == "--version" || arg == "-V"
    }) {
        let build = warpui_kit_core::build_info!();
        println!(
            "{}",
            build.version_line(warpui_kit_core::about::app(
                warpui_kit_core::about::AppId::Station
            ))
        );
        return;
    }
    // The Hyprland global-bind payload: ping the running instance's net
    // thread and exit before any logging/GPUI startup.
    #[cfg(target_os = "linux")]
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg.to_string_lossy() == warp_station_core::hotkey::COPY_PASSWORD_ARG)
    {
        if let Err(err) = warp_station_core::hotkey::ping_copy_password() {
            eprintln!("warp-station: clipboard password ping failed: {err:#}");
            std::process::exit(1);
        }
        return;
    }

    // a live instance owns the single-instance door: hand it this launch and
    // exit before logging touches the same files
    let initial_repo = warp_station::ipc::repo_arg();
    if warp_station::ipc::try_forward() {
        return;
    }

    let _log_guard = logging::initialize();
    logging::install_panic_hook();

    // Portable first launch: fill missing registry entries once, before any
    // render-path readiness gate reads the registry or a launch needs it.
    let needed: &[&str] = if cfg!(windows) {
        &["warp-agent", "warp-notes", "warp-pomodoro", "warp-snapit"]
    } else {
        &["warp-agent", "warp-notes", "warp-pomodoro"]
    };
    if needed
        .iter()
        .any(|app| warpui_kit_platform::sibling::binary(app).is_none())
    {
        warpui_kit_platform::sibling::ensure_bundle();
    }

    application()
        .with_assets(assets::EmbedAssets::new())
        .run(move |cx: &mut App| {
            let (_net_handle, net_sender, event_rx) = warp_station::net::spawn_net_thread();
            let store = cx.new(|cx| Store::new(cx, net_sender));
            if let Some(repo) = initial_repo.clone() {
                store.update(cx, |store, cx| store.request_open_repo(&repo, cx));
            }
            // the shared startup: kit init, the shared text size (seeded from
            // this app's old setting) and palette, follow hooks, the first
            // kit-theme pass and reduced motion
            let (text_size, reduce_motion) = {
                let s = store.read(cx);
                (
                    s.settings().general.text_size.clone(),
                    s.settings().general.reduce_motion,
                )
            };
            warpui_kit_core::bootstrap::init(
                cx,
                text_size.as_deref(),
                reduce_motion,
                |cx: &mut gpui::App| {
                    theme::apply_kit_theme(cx);
                },
            );

            // the companion watches this process (--parent) and exits when Warp Station dies
            #[cfg(windows)]
            {
                if store.read(cx).settings().snapit.auto_start {
                    if let Err(err) = warp_station_core::snapit::start() {
                        tracing::warn!("SnapIt auto-start failed: {err}");
                    }
                }
            }

            #[cfg(windows)]
            if store.read(cx).settings().keep_awake.enabled {
                if let Err(err) = warp_station_core::keepawake::set_enabled(true) {
                    tracing::warn!("Keep awake auto-start failed: {err}");
                }
            }

            // net events → store; the timer-fallback cadence, the burst cap
            // and the gpui-rev caveat live in the pump
            warpui_kit_core::pump::spawn(cx, event_rx, {
                let store = store.downgrade();
                move |cx, event| {
                    let Some(store) = store.upgrade() else {
                        return false;
                    };
                    store.update(cx, |s, cx| s.on_net_event(event, cx));
                    true
                }
            });

            // toasts expire on a once-per-second beat; the same beat tracks the
            // window focus the notification gate needs and the activity clock
            let notice_store = store.downgrade();
            cx.spawn(async move |cx| {
                loop {
                    cx.background_executor()
                        .timer(std::time::Duration::from_secs(1))
                        .await;
                    if let Some(store) = notice_store.upgrade() {
                        store.update(cx, |s, cx| {
                            s.tick_notices(cx);
                            s.check_window_focus(cx);
                            s.check_auto_refresh(std::time::Instant::now(), cx);
                            s.check_activity_refresh(cx);
                            // Installer install/uninstall shows up without a
                            // restart; a removed active plugin's process stops.
                            s.check_plugins(cx);
                            // the Pipelines pane's live follow: only while the
                            // tab is on screen, on the source's own cadence
                            s.check_run_follow(std::time::Instant::now(), cx);
                        });
                    } else {
                        break;
                    }
                }
            })
            .detach();

            // how the window comes up: Settings › General › Start minimized
            let start_minimized = store.read(cx).settings().general.start_minimized;
            let bounds = Bounds::centered(None, size(px(1500.), px(960.)), cx);
            let window_store = store.clone();
            let opening = gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    // the rail, the list and a usable detail pane
                    window_min_size: Some(size(px(960.), px(560.))),
                    // empty by default in GPUI — needed so Hyprland/launchers match
                    // StartupWMClass=warp-station in the desktop entry
                    app_id: Some("warp-station".into()),
                    titlebar: Some(TitlebarOptions {
                        title: Some("Warp Station".into()),
                        appears_transparent: true,
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                cx,
                move |window, cx| cx.new(|cx| MainWindow::new(window_store, window, cx)),
            );
            // The window opens asynchronously; the task must stay alive until
            // it resolves, because dropping it cancels the request.
            cx.spawn(async move |cx| match opening.await {
                Ok((window_handle, _)) => {
                    // This gpui rev has no minimized `WindowBounds`, and
                    // `show: false` only reaches the Windows window: asking
                    // the compositor to minimize the new window is the one
                    // path both platforms honour. Do it on the first frame,
                    // after the window is mapped, and only once: minimizing
                    // immediately and retrying on the next frame leaves that
                    // retry pending while the window is minimized, so it
                    // fires on the first taskbar restore and collapses the
                    // window again.
                    if start_minimized
                        && let Err(err) = cx.update_window(window_handle, |_, window, _| {
                            window.on_next_frame(|window, _| window.minimize_window());
                        })
                    {
                        tracing::warn!("start minimized: {err}");
                    }
                }
                Err(err) => tracing::error!("opening the main window failed: {err:#}"),
            })
            .detach();

            let quit_store = store.clone();
            cx.on_window_closed(move |cx, _window_id| {
                // the notes window closing must not quit the app
                if cx.windows().is_empty() {
                    quit_store.update(cx, |store, _| store.shutdown_plugins());
                    cx.quit();
                }
            })
            .detach();
            cx.activate(true);
        });
}
