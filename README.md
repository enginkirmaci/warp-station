# Warp Station

A repository workbench for Linux and Windows: every repository you work on in
one window — its changes, history, pull requests, pipelines and worktrees —
with the AI surface (commit messages, README drafts, a daily summary) running
in [Warp Agent](https://github.com/enginkirmaci/warp-agent) over its loopback
door.

Part of the [warp suite](https://github.com/enginkirmaci/warp-suite). Rust and
GPUI.

The install bundle, the per-app release assets and the app table are in
[warp-suite's README](https://github.com/enginkirmaci/warp-suite#the-suite).

![Warp Station: the repository rail beside a split Changes diff](docs/screenshots/station.png)

## Run

```sh
cargo run            # debug build
cargo test           # unit tests and headless UI probes
cargo test --locked --manifest-path crates/warp-station-core/Cargo.toml  # core tests, including live git parity checks
```

The first build fetches GPUI and its dependencies and takes a while. It needs
the usual Wayland/Vulkan development packages.

## Install and activate

Warp Station does not install packages itself. **Warp Installer**
(`warp-installer`, in the [warp suite](https://github.com/enginkirmaci/warp-suite))
owns what is installed on this machine — app and plugin package files,
dependencies and the shared `~/.warp/packages.json` record. Station reads that
record and owns activation only: the switches in **Settings → Plugins** and
**Settings → Suite apps**. There is no Packages screen and no plugin
marketplace.

```sh
warp-installer packages list                 # installed and available packages
warp-installer packages on plugin:pomodoro   # install a plugin and its missing dependencies
warp-installer packages on app:warp-notes    # install an app package
warp-installer packages off plugin:pomodoro  # remove the installed files and record
```

- **Plugins.** Settings → Plugins lists each installed `plugin:*` package with
  its version, required packages and an activation switch. A newly installed
  plugin stays off until you enable it, except the first-party Pomodoro and
  the five first-party tool plugins (see below). A plugin's manifest says
  where its page lives: the rail (the default) or the Tools section. Enabling
  adds that entry. Executable plugins start their process only when their page
  is first opened; native plugins are loaded into Station when activated so
  their work can run in the background. Disabling removes the entry and
  stops/unloads the runtime. Neither action deletes the plugin's data under
  `~/.warp/station/plugin-data/<id>/` or removes your saved preference. A
  package that is broken, misses a required package, or is not available on
  this platform (`platforms` in `plugin.json`) is listed with the reason and
  cannot be enabled.
- **Suite apps.** Settings → Suite apps is activation for the installed app
  packages that Station has a switch for: warp-notes. A row exists only while
  its app package is installed; removing the package hides the row, keeps the
  saved preference, and reinstalling brings the row back with that preference.
  SnapIt's auto-start is no longer here: it is a switch on the SnapIt plugin
  page under Tools.
- **Tools.** The Tools section lists the active `surface: "tools"` plugins in
  the old order — Formatters, Clipboard Password, NuGet Package Manager,
  SnapIt, Keep Awake — followed by any other active tool plugins by package
  id, and draws the selected plugin's page beside the list. All five former
  built-in tools are first-party native plugins from `plugins/<id>` packages
  in this repository and are enabled by default on a clean install (SnapIt and
  Keep Awake are Windows-only; SnapIt also requires the `warp-snapit` app
  package). Their data lives under `~/.warp/station/plugin-data/<id>/`: the
  Clipboard Password keeps its encoded password there, NuGet Local its watch
  settings, SnapIt its auto-start switch and Keep Awake its on/off state; the
  SnapIt engine still reads `~/.warp/snapit/`. On upgrade the retired
  `clipboard_password`, `nuget_local`, `snapit` and `keep_awake` sections of
  `settings.json` are only read as fallback activation/preferences and as a
  one-time seed for a plugin's first own settings file; a clean file never
  gains them. The old **Enable Clipboard Password** row and the Suite apps
  **Start SnapIt automatically** row are gone. Ctrl+Shift+V is armed by the
  Clipboard Password plugin itself while it is active. The
  `WARP_STATION_TOOLS_OPEN=formatters|nuget|clipboard|snapit|keep-awake` and
  `WARP_STATION_PAGE=tools` launch hooks still work (the old `nuget` and
  `clipboard` names map to `nuget-local` and `clipboard-password`).
- **Pomodoro** is the first-party native `plugin:pomodoro` package built from
  this repository's `plugins/pomodoro` crate. It has no separate app package:
  its DLL/.so is loaded into Station and owns the timer and state. The page is
  Station's generic native screen with Start/Pause, Skip, Reset, Today and
  Last 7 days, and Settings; custom sound, the separate History screen and
  **Open Pomodoro** are gone. The timer runs while Station is open, resumes on
  the same day and resets on a new day; closing Station stops it. Its switch
  lives in Plugins (the old Suite apps row is gone). An explicit
  `plugins.enabled.pomodoro` choice wins; until you make one, an existing
  `pomodoro.enable_pomodoro` value is used — otherwise Pomodoro is **on** by
  default — and an old key stays only in a file that already carried it,
  hidden. New Pomodoro data lives under
  `~/.warp/station/plugin-data/pomodoro/`; the old `~/.warp/pomodoro/` data
  is not migrated or read.
- **Add plugin.** Settings → Plugins → Add plugin adds a local folder whose
  root contains `plugin.json` for an executable (process) plugin. Station
  validates the package, copies its files to `~/.warp/station/plugins/<id>/`,
  records it in `~/.warp/packages.json` as a `local-plugin` package (the only
  package record Station ever writes) and activates it. Native (`library`)
  manifests are rejected here; they come only from Warp Installer packages.
  The source folder is never written to; a refused or failed add leaves no
  files, record or activation behind.
- **Remove** belongs to Warp Installer: `warp-installer packages off <package-id>`
  removes the package's installed files and record, and refuses while another
  installed package requires it. Station picks the change up on startup, on
  regaining focus, when Settings opens and on its once-a-second check, so no
  restart is needed: the rail entry and page disappear and the managed
  process/library stops or unloads, while your activation preference, the
  plugin's data and a local plugin's source folder and `local-plugin`
  registration stay. Reinstalling
  the package applies the saved choice again; a removed local plugin comes
  back from its recorded folder with `warp-installer packages on plugin:<id>`.

[docs/plugins.md](docs/plugins.md) is the plugin author and operator guide:
package format, executable and native runtime rules, the NDJSON/process and
native library protocols, and the declarative UI blocks.

## What it does

- **Repositories** in a rail, each opening as a tab: Changes, History,
  Worktrees, pull requests, issues and pipelines, with a diff pane and a merge
  editor for a stopped merge, rebase, cherry-pick or revert: pick each conflict
  line from the two sides, stage the file, and Complete or Abort the operation
  without leaving the app.
- **Automatic repo tags.** When a repository is added, the scan derives its
  folder, root, language and platform tags; with *Tag repositories with AI* on,
  Warp Agent also reads its README and adds AI tags. Later scans leave the tags
  alone; the Status card's **Tag with AI** action forces a fresh README run for
  one repository. Settings' **Tag all repositories** proposes fresh tags for
  every repository in one batch: Warp Agent reads the README paths it is
  given, returns a shared vocabulary and per-repository tags, and the table
  replaces all tags once you approve. The prompt also sees the app's current
  tags so the model reuses their names. All tags are ordinary editable chips:
  the per-repository AI action only adds missing ones and never removes
  existing tags.
- **Diff scroll gate.** At the bottom or top of a diff, continuing to scroll
  after a short rest at the edge fills a bar that names the next or previous
  changed file and moves to it — the next file opens at its top, the previous
  file at its end; turning back empties the bar, and `n`/`p` walk the same
  files from the focused diff body. In the Changes file list, `Space` stages or
  unstages the cursor row and moves to the next file.
- **The AI surface** — the commit-message and README wands, the daily summary,
  README tagging and the harness/model/variant catalog — runs in the headless
  [Warp Agent](https://github.com/enginkirmaci/warp-agent) runtime
  (`warp-agent-cli`). Background actions start the headless runtime on demand
  and never open a Warp Agent window; passive status/model reads stay passive.
  The companion must sit beside the registered `warp-agent` GUI: with no
  `warp-agent-cli`, those features are off and the readiness copy names
  `warp-agent-cli` and asks to update or reinstall Warp Agent. Readiness
  checks only that the companion file exists, so a stale executable is not
  detected there; when an action connects, a live old/unknown door is refused
  with restart/update Warp Agent guidance, never the missing-companion copy.
  Explicit window actions — **Open in Warp Agent** and a worktree's **Chat
  here** — ensure the runtime, then launch or attach the Warp Agent GUI and
  hand it the workspace or chat; if the window cannot open, Station says so
  once instead of pretending success. A folder launch assumes the GUI opens
  that folder and reports success once it attaches without a duplicate open.
  The titlebar **Open Warp Agent** tile launches the GUI directly and relies
  on the GUI's single-instance behavior to focus an existing window.
- **The Pomodoro page** is the first-party native `plugin:pomodoro` package:
  its timer/state library runs in Station and its declarative screen shows the
  countdown, phase, cycle, Today/Last 7 days and settings, with Start/Pause,
  Skip and Reset. It works only inside Station; the separate warp-pomodoro
  application is retired.
- **Plugins.** Installed `plugin:*` packages from Warp Installer — or a local
  executable plugin folder added through Settings → Plugins → Add plugin — are
  activated in Settings → Plugins. Active rail plugins appear between Summary
  and Tools; tool plugins appear in Tools. Executable plugins draw the
  declarative page their process returns and native plugins draw their runtime
  screen through Station's host controls. See [Install and activate](#install-and-activate) and
  [docs/plugins.md](docs/plugins.md).
- **Worktrees** for a repository are listed with their branch, path,
  uncommitted count and distance from upstream; a chat can be started inside
  one by opening the Warp Agent window on that checkout and sending one
  `new-chat` call for the checkout folder.
- **Keyboard-first**: `?` opens the shortcut sheet, `Shift`+letter launches an
  app, and every list's right edge drags.

## Where it keeps its files

Its own files live under `~/.warp`; the shared notes store lives at `~/notes`:

| Path | What |
| --- | --- |
| `~/.warp/station/settings.json` | this app's versioned settings, including plugin activation (`plugins.enabled`) and the Suite apps switches |
| `~/.warp/packages.json` | the shared package registry: what Warp Installer has installed (Station writes only a local plugin's `local-plugin` record; activation is never stored here) |
| `~/.warp/station/plugins/<id>/` | installed plugin package copies |
| `~/.warp/station/plugin-data/<id>/` | each plugin's private data, kept on disable/removal; native Pomodoro and the tool plugins keep their settings, history/state here |
| `~/.warp/station/plugin-cache/<id>/` | private copies of native plugin libraries that Station loads; disposable and cleaned up |
| `~/.warp/apps.json` | the suite app executable registry, written by Warp Installer |
| `~/.warp/station/cache/` | the repository and model caches (disposable) |
| `~/.warp/station/cache/ai_tags.json` | the README AI-tag cache, keyed by README content hash (regenerable) |
| `~/.warp/station/assistant/` | the prompt templates |
| `~/.warp/logs/` | the suite's shared rolling logs |
| `~/.warp/snapit/` | the SnapIt settings and layouts, shared with warp-snapit |
| `~/notes` | the notes store, shared with warp-notes |

Repo tags live in `settings.json`, so the cache is disposable. Package install
state lives in `packages.json`; activation preferences live in `settings.json`
and never in the package registry. These paths are the current layout; the app
reads and writes only them and leaves older locations untouched.

## License

GPL-3.0. See [LICENSE](LICENSE).
