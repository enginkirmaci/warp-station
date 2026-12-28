# Station plugins

Warp Station supports two plugin runtimes. Executable plugins run as separate
processes and send declarative pages over NDJSON; native plugins load a
platform library (DLL/.so) into Station and return their declarative screen at
runtime. This guide is for plugin authors and for operators installing packages
on a machine. The approved contracts are [SPEC.md](../SPEC.md) (plugin V1),
[SPEC-installer-packages.md](../SPEC-installer-packages.md) (Installer-owned
installation) and
[SPEC-pomodoro-native-plugin.md](../SPEC-pomodoro-native-plugin.md) (native
runtime and the Pomodoro migration) and
[SPEC-tools-plugins.md](../SPEC-tools-plugins.md) (the five Tools plugins);
this page explains how they fit together today.

## Who owns what

- **Warp Installer** (`warp-installer`, in the
  [warp suite](https://github.com/enginkirmaci/warp-suite)) installs and removes
  packages: app and plugin files, their dependencies and the shared registry
  `~/.warp/packages.json`. Its `packages list/on/off` commands never touch
  Station's activation settings.
- **Warp Station** reads that registry and owns activation: the **Plugins**
  and **Suite apps** sections of Settings store their choices in
  `~/.warp/station/settings.json` and run or stop the plugins you enable. It
  installs nothing on its own except the local package you add with
  **Add plugin**.
- **Runtime boundary.** Executable plugins start lazily in their own process
  when their page is first opened. Native plugins are trusted libraries from
  Installer packages; Station loads them into its own process when activated
  so work such as Pomodoro's timer can continue while another section is open.
- There is **no Packages screen** in Station, no plugin marketplace, no GUI
  installer and no automatic update from Station. Packages come from Warp
  Installer sources or from Add plugin.

The Installer's commands and publishing pipeline are documented in the
[warp-installer README](https://github.com/enginkirmaci/warp-suite/blob/main/tools/warp-installer/README.md),
the package registry in
[settings-schema.md](https://github.com/enginkirmaci/warp-suite/blob/main/docs/agents/settings-schema.md#package-registry),
and the delivery flow in
[delivery.md](https://github.com/enginkirmaci/warp-suite/blob/main/docs/agents/delivery.md).

## Install, activate, remove

### Installer commands

Every package has a canonical `kind:id`: `app:<slug>` for an app and
`plugin:<slug>` for a plugin, where `<slug>` is a lowercase ASCII slug
(`a-z`, `0-9`, single hyphens, no leading/trailing hyphen, at most 40
characters). App commands such as `install --app <name>` keep taking an app
name; `packages` takes canonical ids.

```sh
warp-installer packages list
warp-installer packages list --installed
warp-installer packages list --available --kind plugin --channel team
warp-installer packages on plugin:pomodoro
warp-installer packages on plugin:pomodoro --dry-run
warp-installer packages on app:warp-notes --source local-build
warp-installer packages off plugin:pomodoro
warp-installer packages off app:warp-notes --yes
```

- `packages list [--installed|--available] [--kind app|plugin] [--channel NAME]`
  merges installed records and every known source into one line per package:
  state (`installed` / `not installed`), kind, name, version, platform,
  `requires` and source labels. A broken source prints an `unavailable <source>`
  line without failing the listing. `--installed` and `--available` are
  exclusive. The listing reads the registry without writing it.
- `packages on <package-id> [--source channel|suite|local-build|local-plugin] [--channel NAME] [--dry-run] [--yes]`
  installs the package and its missing dependencies, dependencies first. With
  one available source it chooses it; with several it stops with an ambiguity
  error listing them and asks for `--source`. `--channel` only selects the
  manifest for a `channel` source.
- `packages off <package-id> [--dry-run] [--yes]` removes the package's owned
  files and registry record. It refuses while another installed package
  requires the target and names the dependents; nothing is removed
  automatically. Turning a dependent off never turns its dependency off.
- Both `on` and `off` are idempotent: an installed `on` prints
  `already installed`, an absent `off` prints `already off`.
- `--dry-run` prints the `would install` / `would update` / `would remove`
  plan and ends with `dry run: no files or settings were changed`; it writes,
  removes and closes nothing.
- `on` and `off` look for running processes started from the files they will
  replace or remove and ask before closing them. `--yes` approves the close
  and is required in a non-interactive session while such processes run.
- **Installation is not activation.** `packages on` never enables a plugin or
  changes a Suite apps switch; a newly installed plugin is inactive until you
  enable it in Station (Pomodoro's legacy default is the one exception,
  below).

Sources:

| Source | Apps | Plugins | Meaning |
| --- | --- | --- | --- |
| `channel` | yes | yes | The selected channel manifest (default channel, or `--channel NAME`). |
| `suite` | yes | yes | The installed combined suite bundle's package index and recorded bundle folder. |
| `local-build` | yes | no | A suite-local `dist/<platform>/<app>/` payload. |
| `local-plugin` | no | yes | A local plugin folder recorded by Station's Add plugin flow. |

App packages keep the Installer's existing install-mode boundary: a combined
suite bundle cannot be mixed with `channel`/`local-build` app packages.
Plugin packages are independent of that split, though an indexed bundle
install still refuses a plugin id already installed from another source.
`warp-installer update --channel NAME` updates channel-sourced plugin
packages along with apps unless `--app` narrows it to apps. A combined bundle
written before package indexes existed only supports whole-bundle
install/uninstall.

### Where packages live

| Path | What |
| --- | --- |
| `~/.warp/packages.json` | The one canonical install state (`schema_version: 1`), written through the shared `warpui_kit_platform::packages` API. No activation state is stored here. |
| `~/.warp/packages.json.lock` | The sidecar lock held during registry writes. |
| `~/.warp/station/plugins/<id>/` | The installed copy of each plugin package. Its root is the plugin's working directory. |
| `~/.warp/station/plugin-data/<id>/` | The plugin's private data directory. Station creates it and never removes it on disable or package removal; native Pomodoro and the first-party tool plugins keep their settings/history/state here. |
| `~/.warp/station/plugin-cache/<id>/` | Disposable copies of installed native libraries that Station loads instead of locking package files. Cleaned up when the plugin unloads and on startup. |
| `~/.warp/apps.json` | The suite app executable registry, written by Warp Installer; Station only reads it. |

The registry record for a package carries its canonical id, kind, name,
version, platform, source, owned absolute `files`, the current-platform
`executable` when it has one, `install_dir` for a plugin
(`~/.warp/station/plugins/<id>/`) and its canonical `requires`. Native plugins
are resolved through their manifest's `library` map, so the record's
`executable` is `null`; `files` still lists the manifest and library the
Installer owns. It has no enabled field. `local_sources` keeps the
reinstallable `local-build` and `local-plugin` folders even after the installed
record is removed, which is why `packages on` can bring a local plugin back
after `packages off`.

`~/.warp/pomodoro/` is retired: the native Pomodoro plugin ignores it, does not
migrate it and never deletes it. Existing users can remove it manually when
they no longer need the old data.

Writes are complete, validated documents replaced atomically under the lock.
A missing registry is the empty registry; a corrupt, unversioned or
foreign-version document is an error. The Installer stops with an error and
never rewrites it. Station shows **Plugins unavailable** in Settings and
closes plugin activation until the registry is repaired; it never guesses at
installed state or removes records. Unknown fields at `schema_version: 1` are
preserved on save.

### Activation in Station

Station re-reads the registry on startup, when the window regains focus, when
Settings opens and on its once-a-second beat, so an Installer install or
removal shows up without restarting Station.

- **Settings → Plugins** lists the installed `plugin:*` records in dependency
  order (required plugins before dependents, independent plugins by package
  id). Each row shows the manifest's name, version, required packages and an
  activation switch. A package with a broken manifest, a missing install
  folder, a mismatched record or an executable that does not match
  `plugin.json` stays visible with the reason and never launches.
  - A healthy plugin with no saved choice is **off**, except Pomodoro and the
    five first-party tool plugins (`formatters`, `clipboard-password`,
    `nuget-local`, `snapit`, `keep-awake`), which are **on** by default. For
    those two legacy-gated tools, an existing `clipboard_password` /
    `nuget_local` section still supplies the fallback switch value when
    `plugins.enabled.<id>` is absent (see [Retired tool settings](#retired-tool-settings)).
  - Enabling a plugin with a missing required package, an unsupported platform
    (`platforms` in `plugin.json`) or no available runtime is refused with the
    reason and writes nothing. A row that is blocked and off has its switch
    disabled.
  - The switch writes `plugins.enabled["<id>"] = true|false` in
    `settings.json`, preserving every unknown key and the legacy Pomodoro and
    tool flags. The choice survives package removal and is re-applied when the
    package returns.
  - A plugin's manifest `surface` decides where its page lives: the rail by
    default, or the **Tools** section. Enabling adds that entry. An executable
    plugin's process starts when its page is first selected. A native plugin
    is loaded into Station on activation, initialized and ticked while active,
    so its background work runs even when its page is not selected. Disabling
    stops the process or shuts down and unloads the native library, removes the
    entry and parks page polling; re-enabling brings it back. An executable
    plugin still waits for its page selection before starting.
    - A removed or replaced active package's process is stopped or native
      session shut down, and its rail/Tools entry and page disappear on the
      next refresh (or immediately on the next beat).
    - If a required package disappears, a plugin that was active becomes
      blocked, its runtime stops and the row shows the missing packages.
    - A native plugin that cannot be loaded, has an unsupported ABI or fails
      `init` is blocked with the reason and never reaches the rail or Tools. A
      failure after activation (UI/action/tick) shows an error on the page with
      **Retry**, which starts a fresh native session; other plugins keep
      running.
  - The Plugins section has **no Remove action**. Removal is
    `warp-installer packages off <package-id>`.
- **Settings → Suite apps** holds activation for installed app packages that
  Station has a switch for: **Enable warp-notes** when `app:warp-notes` is
  installed. A row exists only while its app package is installed. The saved
  preference (`warp_notes.enable_warp_notes`) survives removal and reapplies
  when the package is installed again. Apps without a Station activation
  surface stay installed packages with no row. The old **Enable Pomodoro**,
  **Enable Clipboard Password** and **Start SnapIt automatically** rows are
  gone; SnapIt's auto-start is a switch on its plugin page under Tools.
- **Add plugin** (in Settings → Plugins) is the one place Station installs
  something. See [Local plugin folders](#local-plugin-folders-add-plugin).

### Pomodoro

Pomodoro is the first-party **native** plugin package `plugin:pomodoro`, built
from this repository's `plugins/pomodoro` crate (Installer source
`app = "warp-station"`, `path = "plugins/pomodoro"`). Its manifest carries the
platform library and ABI version, with no app dependency:

```json
{
  "schema_version": 1,
  "id": "pomodoro",
  "name": "Pomodoro",
  "description": "Focus timer",
  "version": "2.0.0",
  "library": {
    "linux": "lib/libpomodoro.so",
    "windows": "lib/pomodoro.dll"
  },
  "abi_version": 1
}
```

`warp-installer packages on plugin:pomodoro` installs only the plugin package;
there is no `app:warp-pomodoro` package or running application. On activation
Station loads the library into its own process from
`~/.warp/station/plugin-cache/pomodoro/`, checks ABI version 1 and keeps one
session per plugin. The library owns the timer, phase/cycle, settings, history
and state; Station ticks it about once a second while active (even when the
Pomodoro page is not selected), renders the returned native screen and applies
its notification/alert effects. The timer stops when Station closes or the
plugin is disabled; a clean shutdown saves the current session state.

The page is the generic native screen at the old rail position, using the timer
icon and `rail-pomodoro` selector. It shows:

- **Timer:** Running/Paused status, remaining time and phase, cycle/Today/Last
  7 days, and Start/Pause, Skip and Reset. Skip is disabled while paused.
- **Settings:** Focus, short-break and long-break minutes, long-break cycle,
  auto-start breaks/focus, desktop notifications and alert sound.

The session resumes from `~/.warp/station/plugin-data/pomodoro/` the same local
day (kept running if it was running), resets to a paused Focus phase when the
saved session is from an earlier day, and keeps Today/Last 7 days history
(last 500 completed Focus sessions). A continuously running session that
crosses midnight is not reset. Custom sound/volume, the separate History
screen, reduce-motion, ring and **Open Pomodoro** are gone. The old
`warp-pomodoro` app and `~/.warp/pomodoro` data are retired and ignored.

The activation switch is in Settings → Plugins. Turning it off hides the rail
entry, unloads the library (saving state) and falls back to Repositories if the
page was selected; the activation preference and plugin data stay. The page is
not available when the package is missing or blocked; Settings shows the
reason.

### Tools and the first-party tool plugins

The five former built-in tools are first-party native plugins from this
repository's `plugins/<id>` crates, installed and updated through Warp
Installer like Pomodoro:

| Plugin | Manifest | Data under `~/.warp/station/plugin-data/<id>/` |
| --- | --- | --- |
| `formatters` | `surface: "tools"` | session-only history/state; no persistent file |
| `clipboard-password` | `surface: "tools"` | `settings.json`: `{"schema_version":1,"encoded_password":"<base64>"\|null}` |
| `nuget-local` | `surface: "tools"` | `settings.json`: `watch_folder`, `filter`, `file_copy_delay_ms`, `count_reset_interval_seconds` |
| `snapit` | `surface: "tools"`, `platforms: ["windows"]`, `requires: ["app:warp-snapit"]` | `settings.json`: `{"schema_version":1,"auto_start":false}`; layouts and engine settings stay in `~/.warp/snapit/` |
| `keep-awake` | `surface: "tools"`, `platforms: ["windows"]` | `settings.json`: `{"schema_version":1,"enabled":false}` |

- **Tools section.** The rail entry and `WARP_STATION_PAGE=tools` are kept. The
  list is the active `surface: "tools"` plugins, ordered by the old fixed
  order — Formatters, Clipboard Password, NuGet Package Manager, SnapIt, Keep
  Awake — then any other active tool plugins by canonical package id. Rows
  show the plugin's `name` and `description` (`tool-<plugin-id>` selector; the
  old dynamic hints now live in each page's `status` block). The first active
  tool is selected initially; the last choice is kept while it stays active;
  if it is disabled, removed or blocked, the selection falls back to the first
  active tool. With no active tool the list says `No tools enabled` and the
  detail says `No tools enabled — install or enable tool plugins in Settings →
  Plugins.`. Tool plugins never appear in the rail (`rail_plugins` returns only
  `surface: "rail"`).
- **Page cache.** One page entity per tool plugin is kept while Tools is open,
  so switching tools keeps unsent edits and scroll positions; a plugin that
  stops being active loses its cached page. A selected native plugin gets a `ui`
  request on selection (SnapIt re-reads its layouts there). The local poll runs
  only while Tools is selected and the window is active and visible; the
  Store's native actor keeps ticking in the background.
- **Legacy open hook.** `WARP_STATION_TOOLS_OPEN=formatters|nuget|clipboard|snapit|keep-awake`
  still opens Tools with the matching plugin selected; the old names map
  `nuget` → `nuget-local` and `clipboard` → `clipboard-password`. If the target
  is not active, the first active tool is selected.

### Retired tool settings

The old `nuget_local`, `clipboard_password`, `snapit` and `keep_awake` sections
of `~/.warp/station/settings.json` are optional legacy inputs, like
`pomodoro`: they are read when a file already carries them, preserved
(including unknown fields) on save, and never added to a clean file. A clean
install has no such sections, so the five tool plugins default to enabled.

When `plugins.enabled.<id>` has no entry and the matching section exists, its
old activation switch applies:

| Plugin | Legacy activation key |
| --- | --- |
| `clipboard-password` | `clipboard_password.enable_clipboard_password` |
| `nuget-local` | `nuget_local.enable_nuget` |

`formatters`, `snapit` and `keep-awake` have no legacy activation switch and
are enabled by default (subject to package/platform/requirements checks).
Pomodoro's rule is unchanged.

**One-time seeding.** The first time an installed, healthy, enabled tool plugin
is about to start and its own `plugin-data/<id>/settings.json` does not exist,
Station writes the old data into it atomically:

| Plugin | Seeded legacy values | Plugin file shape (`schema_version: 1`) |
| --- | --- | --- |
| `formatters` | — (no persisted settings) | — |
| `clipboard-password` | `clipboard_password.encrypted_password` | `{"schema_version":1,"encoded_password":"<base64>"\|null}` |
| `nuget-local` | `watch_folder`, `nuget_package_filter`, `file_copy_delay_ms`, `count_reset_interval_seconds` | `{"schema_version":1,"watch_folder":null\|"...","filter":"*.nupkg","file_copy_delay_ms":2000,"count_reset_interval_seconds":60}` |
| `snapit` | `snapit.auto_start` | `{"schema_version":1,"auto_start":false}` |
| `keep-awake` | `keep_awake.enabled` | `{"schema_version":1,"enabled":false}` |

Only after the seed is safely on disk does Station clear the consumed data
fields (leaving the sections and activation bools for the fallback, and
preserving unknown fields). A write failure leaves the old data in place and
the plugin starts with its defaults; a plugin that has no legacy section, or
whose own settings file already exists, is never seeded (user data is never
overwritten). Seeding happens once; disabling or removing a plugin keeps both
its data and its activation preference.

### Legacy and removed behavior

Existing settings keep their meaning:

- `plugins.enabled` (bare plugin id → bool) is the activation map. An explicit
  `true`/`false` always wins.
- `pomodoro.enable_pomodoro` is the legacy preference for Pomodoro. For
  `pomodoro`, when `plugins.enabled.pomodoro` has no entry, Station reads
  `pomodoro.enable_pomodoro`; if that is absent too, Pomodoro is **on**. The
  old key is preserved across saves when an existing file already carries it,
  is no longer shown in Settings, and is not added to a clean file. The first
  flip of the Pomodoro switch writes
  `plugins.enabled.pomodoro`; flipping it back to on writes an explicit
  `true`, which also wins over a legacy `false`.
- The retired V1 `plugins.installed` list is ignored. Nothing reads it for
  installed state (that comes only from `~/.warp/packages.json`); if present
  it is carried through saves as an unknown key.
- The Suite apps **Enable Pomodoro** row (and the old fixed rich Pomodoro page)
  is removed; Pomodoro's activation switch is the row in Plugins and its page
  is rendered from the native screen.
- The retired `nuget_local`, `clipboard_password`, `snapit` and `keep_awake`
  sections are optional legacy inputs, not added to a clean file. Their
  fallback activation, one-time seeding and the removed **Enable Clipboard
  Password** / **Start SnapIt automatically** rows are described under
  [Retired tool settings](#retired-tool-settings) and
  [Tools and the first-party tool plugins](#tools-and-the-first-party-tool-plugins).
- `WARP_STATION_PAGE=pomodoro` still selects the Pomodoro section on launch,
  but only while the installed `plugin:pomodoro` package is active; otherwise
  Station falls back to Repositories.
- A combined suite bundle without a package index keeps whole-bundle
  behavior: `packages list` reports it as having no package index and
  `packages on/off` cannot toggle its packages.
- Legacy `~/.warp/channel-state.json` installs are mirrored into
  `~/.warp/packages.json` by the first mutating Installer command that
  touches package state; `packages list` reports them without writing.

## Plugin package format

A plugin package is a folder whose root contains `plugin.json`. It is installed
under `~/.warp/station/plugins/<id>/`. A runnable package has one of two
runtimes: an **executable** plugin (a separate process) or a **native library**
plugin (a DLL/.so loaded into Station from a private cache copy). A legacy
app-backed manifest (a `requires`-only package) is still parsed, but Station
has no built-in adapters and blocks its activation.

Standalone (executable) plugin:

```json
{
  "schema_version": 1,
  "id": "focus-timer",
  "name": "Focus Timer",
  "description": "A small focus timer",
  "version": "1.0.0",
  "executable": {
    "linux": "bin/focus-timer",
    "windows": "bin/focus-timer.exe"
  },
  "window": false
}
```

Native library plugin (built from a Cargo cdylib package):

```json
{
  "schema_version": 1,
  "id": "focus-timer",
  "name": "Focus Timer",
  "description": "A small focus timer",
  "version": "1.0.0",
  "library": {
    "linux": "lib/libfocus_timer.so",
    "windows": "lib/focus_timer.dll"
  },
  "abi_version": 1
}
```

### `plugin.json` fields

| Field | Required | Rule |
| --- | --- | --- |
| `schema_version` | yes | Only `1` is accepted; any other version is rejected with a clear error. |
| `id` | yes | Lowercase ASCII slug: `a-z`, `0-9`, single hyphens, no leading/trailing hyphen, at most 40 characters. Bare id; the package registry stores it as `plugin:<id>`. `pomodoro`, `formatters`, `clipboard-password`, `nuget-local`, `snapit` and `keep-awake` are reserved for first-party packages. |
| `surface` | no | Where an active plugin's page lives: `"rail"` (default) or `"tools"`. Any other value is rejected. |
| `platforms` | no | Non-empty, duplicate-free array of `linux` and/or `windows`; absent means both. A package that does not support the current platform stays installed and visible with an explicit activation block (`plugin '<id>' is not available on <platform>`) and is not built or published for that platform. |
| `name` | yes | Trimmed, non-empty display name for the rail and page title. |
| `description` | no | Defaults to empty; trimmed; shown under the page title. |
| `version` | yes | Trimmed, non-empty version text. It is displayed and recorded; Station does not use it for update decisions. |
| `executable` | no | Object keyed `linux` and `windows` with package-relative file paths. Required to have the current platform's key when the field is present. Mutually exclusive with `library`. |
| `library` | no | Native plugin object keyed `linux` and `windows` with package-relative library paths. Required to have the current platform's key when present; requires `abi_version`. Mutually exclusive with `executable`. |
| `abi_version` | with `library` | The native ABI version; only `1` is accepted. Required when `library` is present and rejected without it. |
| `requires` | no | Array of canonical package ids (`app:<slug>` or `plugin:<slug>`). No duplicates and no self-reference (`plugin:<own-id>`). Required to be non-empty only when both `executable` and `library` are omitted (legacy app-backed form). |
| `window` | no | Defaults to `false`. `true` adds **Open window** to the page header and lets Station send `open_window`. Not allowed for a native library plugin. |

Unknown top-level manifest fields are ignored for forward compatibility. The
manifest never describes UI; the plugin sends its UI at runtime.

**`executable` rules.** When `executable` is declared, the current platform's
key must exist (`linux` on Linux, `windows` on Windows — other platforms are
not supported). Each declared path must be relative, must not start with `/`,
`\` or a drive letter, must not contain a `..` segment, and must stay inside
the package. The current platform's file must exist inside the package after
symlinks are resolved, be a regular file and, on Unix, carry an execute bit.
If both `executable` and `library` are omitted and `requires` is non-empty the
package is the legacy **app-backed** form.

**`library` rules.** A native plugin has `library` + `abi_version: 1`. The
current platform's key must exist; every path must be relative, must not start
with `/`, `\` or a drive letter, must not contain a `..` segment, and must stay
inside the package. The installed file must be a regular file; it does not need
an execute bit. `window: true` is rejected. Native packages come only from
Installer (suite/channel) sources; Station's local Add plugin flow rejects
them. The library is copied into Station's private plugin cache before loading,
so the installed package file is never locked by the loader.

**`requires` rules.** Use canonical `app:<slug>` / `plugin:<slug>` ids.
Requirements are package ids, not folder paths. A plugin cannot require
itself; duplicates are rejected. The Installer rejects dependency cycles when
publishing and installing. Station combines the manifest's `requires` with
the record's `requires` when checking activation, so a stale record cannot
hide a missing dependency. Every required package must be installed; a
missing one blocks activation and names the package. Removing a required
package is refused by the Installer while an installed package still
requires it.

Station registers no built-in app-backed adapter; a legacy app-backed package
stays visible in Settings but cannot be enabled and starts nothing. A local
plugin added through Add plugin cannot use the reserved `pomodoro` id or a
`library` manifest. An executable plugin may still declare `requires`; it
activates only when both its executable is valid and all required packages are
installed.

### Package files and archives

- Executable packages from a **git checkout** carry their tracked files only:
  ignored/untracked files and any `.git` entry are excluded, and `plugin.json`
  plus a declared executable must be tracked.
- A native package's source is a Cargo package with exactly one `cdylib`
  target. Installer builds it for the host platform (release, locked, shared
  suite target/toolchain) and packages only `plugin.json` plus the built
  library at the manifest's current-platform path; source files, `Cargo.toml`,
  `Cargo.lock` and `target/` never enter the payload. The source manifest's
  library file need not exist before the build; it is checked after packaging
  and on install.
- A package folder **outside git** contributes its regular files, still
  skipping any `.git` entry.
- Symlinks and other special entries are refused. Packages carry regular
  files only.
- The Installer packages configured plugin entries from `suite.toml`
  (`build --plugin <name>`, `build --changed`), publishes them to a channel's
  optional `plugins` map (`channel publish --plugin <name>`), and stages them
  into combined suite bundles (`suite assemble`) with their package-index
  entries. See the
  [warp-installer README](https://github.com/enginkirmaci/warp-suite/blob/main/tools/warp-installer/README.md#plugin-packages)
  and
  [delivery.md](https://github.com/enginkirmaci/warp-suite/blob/main/docs/agents/delivery.md#plugin-packages).
- A plugin entry in `suite.toml` names one source: `path` (a package folder),
  `app` + `path` (a package folder inside an `[apps.<name>]` checkout, used by
  Pomodoro), or `repo` + `tag` (a pinned plugin checkout under `plugins/`).
  Its `requires` must match the manifest's `requires` (order aside). Local Add
  plugin does not publish anything to a channel; a publisher workflow for a
  local folder is out of scope for this release.

## Local plugin folders (Add plugin)

Settings → Plugins → **Add plugin** takes a folder path (typed or chosen with
**Browse…**) whose root holds `plugin.json`, then:

1. Canonicalizes the folder and validates `plugin.json` with the same rules as
   above. The `pomodoro` id and any native `library` manifest are refused; a
   local plugin must be an executable (process) plugin.
2. Refuses the add if `plugin:<id>` is already installed, already has a known
   `local-plugin` source in `~/.warp/packages.json`, or if
   `~/.warp/station/plugins/<id>/` already exists. The inline error names the
   Installer command to use instead:
   - installed: remove it first with `warp-installer packages off plugin:<id>`;
   - known local source but not installed: reinstall it with
     `warp-installer packages on plugin:<id>`.
3. Collects the folder's regular files recursively (skipping `.git`; refusing
   symlinks and other special entries). The manifest must be one of them, and
   a declared executable must resolve inside the folder and be one of those
   files.
4. Copies the files into a temporary sibling of the install folder and renames
   it to `~/.warp/station/plugins/<id>/` only when every file copied. The
   source folder is never written to.
5. Writes the package record through the shared package API:
   `PackageSource::LocalPlugin { folder }`, the copied `files`, the installed
   `executable` if any, `install_dir` and `requires`. This `local-plugin`
   record is the **only** record Station is allowed to write; the Installer
   sees it in `packages list`.
6. Activates the plugin (sets `plugins.enabled.<id> = true`). If activation is
   refused or the settings save fails, the record, its local source entry and
   the copied files are rolled back and the inline error is shown.

`Add plugin` is an explicit user action, so a successful add is enabled
immediately — unlike `warp-installer packages on`, which installs and leaves
activation alone. Its process starts only when the rail entry is first
selected. A local plugin that requires a missing package, or a legacy
app-backed local plugin with no adapter, cannot be activated and therefore
rolls back with the reason. Native library plugins are not supported here;
they are installed by Warp Installer.

To update a local plugin's files, edit its recorded source folder, then:

```sh
warp-installer packages off plugin:<id>   # keep the source folder and local_sources entry
warp-installer packages on plugin:<id>    # reinstall from the recorded folder
```

`packages off` keeps the source folder, the `local-plugin` source record, the
plugin's data, and Station's activation preference. `packages on` reinstalls
from the recorded folder; if that folder is gone it fails with a "no
registered local-plugin source" / missing-folder error. While that
`local_sources` entry exists, Add plugin refuses the same id even after
`packages off`; changing a local plugin to a different source folder means
clearing its `local_sources` entry in `~/.warp/packages.json` (no command
does this yet), then adding the new folder again.

## Runtime protocols

### Process lifecycle

- Station runs one managed OS process per executable plugin id. Plugin code is
  never loaded into Station's process.
- The process is **lazy**: creating the session on activation or launch spawns
  nothing. The first `ui`, `invoke` or `open_window` request starts it; later
  requests reuse the same process. Leaving the page does not stop the
  process; the hidden page sends no requests.
- Working directory: the installed package folder
  (`~/.warp/station/plugins/<id>/`).
- Environment variables: `WARP_STATION_PLUGIN_ID` (bare plugin id),
  `WARP_STATION_PLUGIN_DIR` (installed package folder) and
  `WARP_STATION_PLUGIN_DATA_DIR` (the private data folder, created before
  launch). No other plugins' settings are passed.
- `stdout` is reserved for the protocol. Anything written there that is not a
  valid response line breaks the exchange. Write logs to `stderr`; Station
  drains it into the suite log.
- Requests for one plugin are serialized: at most one request is in flight.
  A caller that sends while a request is running waits for the queue.
- A response is bounded to 8 MiB on one line. The request timeout is 10
  seconds. On Linux the plugin runs in its own process group and its
  descendants are cleaned up with it; on Windows the console is hidden.
- On station shutdown the input stream is closed. A plugin must exit on
  EOF; after a 2-second grace Station terminates it, then kills the process
  tree if needed. A stale session clone from before a disable, removal or
  upgrade is retired and can never respawn a process.
- There is no automatic restart loop. A crashed, timed-out or protocol-
  breaking process leaves the page in an error state with **Retry**; Retry
  starts exactly one fresh process.

### Frames

The protocol is one UTF-8 JSON object per line (NDJSON) in both directions.

Station request:

```json
{"id": 1, "method": "ui", "params": {}}
```

Success response:

```json
{"id": 1, "ok": true, "result": {"blocks": []}}
```

Error response:

```json
{"id": 1, "ok": false, "error": "human-readable message"}
```

The `id` must match the request. A success must carry `result`; an error
response must carry an `error` string. An application error (`ok: false`)
reports Station's error state without killing the process; malformed JSON,
an id mismatch, a missing result, a timeout, a closed stdout or an
unexpectedly exited process tears the process down and reports the error.

| Method | Params | Result |
| --- | --- | --- |
| `ui` | `{}` | `{"blocks": [...]}` — the current declarative view. |
| `invoke` | `{"action": "<id>"}` | `{"blocks": [...]}` — the view after the action. |
| `open_window` | `{}` | `{}` — show or raise the plugin's own window. Sent only when the manifest has `"window": true`. |

### Declarative view (executable plugins)

A view is `{"blocks": [...]}`. Station owns every widget, color token,
accessibility label and layout; the plugin supplies data only. The allowed
blocks are a closed set:

| Block | Fields | Station draws |
| --- | --- | --- |
| `markdown` | `text` (required string) | Markdown with Station's renderer; raw HTML/scripts are not executed. |
| `list` | `items`: array of `{title, subtitle?, badge?, tone?, action?}` | Quiet list rows. A row with an `action` id sends `invoke` when clicked. `title` is required; string fields are optional; `action` must not be empty. |
| `status` | `label` (required string), `tone?` | A compact status label. |
| `actions` | `items`: array of `{id, label, kind?, disabled?}` | Accessible buttons that send `invoke`; `id` must not be empty; `kind` is `primary` or `secondary` (default `secondary`). |

`tone` is one of `neutral` (default), `accent`, `warning`, `danger` or
`success`. Unknown block types, unknown fields inside a block/item, missing
required fields, invalid tone/kind or an empty action id reject the **whole**
view: Station shows an error state with Retry instead of partial UI. A view
with no blocks shows the empty state ("Nothing to show yet").

The page:

- fetches `ui` on first selection and after every `invoke`;
- polls `ui` once a second only while the plugin page is selected and the
  window is active and visible; hidden or unfocused pages send no requests;
- disables action and list controls while an action is in flight and shows
  **Working…** in the header;
- shows a loading state, the empty state, and an error card with the message
  and **Retry**; Retry starts or reacquires exactly one process;
- shows **Open window** only when the manifest's `window` is `true`; the
  button is disabled while a request is in flight or while the page is in its
  error state, so only Retry can start a fresh process.

### Minimal example

An executable plugin can be any language. This Python file (marked executable
on Unix) and manifest make a working page that counts invocations:

`plugin.json`:

```json
{
  "schema_version": 1,
  "id": "counter",
  "name": "Counter",
  "description": "Counts button presses",
  "version": "1.0.0",
  "executable": {"linux": "bin/counter", "windows": "bin/counter.exe"}
}
```

`bin/counter` (Linux; on Windows ship an executable with the same protocol):

```python
#!/usr/bin/env python3
import json
import sys

count = 0

def view():
    return {"blocks": [
        {"type": "status", "label": f"Pressed {count} times", "tone": "accent"},
        {"type": "actions", "items": [
            {"id": "press", "label": "Press", "kind": "primary"},
        ]},
    ]}

for line in sys.stdin:
    request = json.loads(line)
    method = request["method"]
    if method == "ui":
        result = view()
    elif method == "invoke":
        count += 1
        result = view()
    elif method == "open_window":
        result = {}
    else:
        print(json.dumps({"id": request["id"], "ok": False,
                          "error": f"unknown method: {method}"}), flush=True)
        continue
    print(json.dumps({"id": request["id"], "ok": True, "result": result}),
          flush=True)
```

The manifest declares `linux` and `windows` entries, so a real package that
should install on both platforms needs both files; this example's `windows`
entry is a placeholder.

## Native plugin runtime

Native plugins are trusted libraries from Installer packages (the Pomodoro
package is built from this repository's `plugins/pomodoro` crate). Station
loads one instance per plugin id into its own process when the plugin is
activated, from a private cache copy under
`~/.warp/station/plugin-cache/<id>/`; the installed package file stays
replaceable and removable while loaded. Activation checks the manifest
`abi_version` and the library's exported ABI version, calls `init`, and keeps
the native worker going. Native plugins are ticked about once a second while
active, even when their page is not selected and the window is unfocused;
closing Station, disabling the plugin, or replacing/removing the package shuts
the session down and unloads the library. User data under
`~/.warp/station/plugin-data/<id>/` is kept.

### C ABI v1

```c
typedef struct WarpPluginBuffer {
    uint8_t *ptr;
    size_t len;
} WarpPluginBuffer;

uint32_t warp_plugin_abi_version(void);
WarpPluginBuffer warp_plugin_call(const uint8_t *request, size_t request_len);
void warp_plugin_free(WarpPluginBuffer response);
```

- `warp_plugin_abi_version()` returns `1`. A missing symbol or a different
  version blocks activation.
- `warp_plugin_call` takes a UTF-8 JSON request and returns a JSON response in
  a plugin-allocated buffer; Station reads it, validates it and calls
  `warp_plugin_free` on the same library. Responses larger than 8 MiB are
  rejected. A plugin must catch its own panics and return an error envelope;
  panics must not cross the C boundary.
- A plugin is one loaded instance: `init` once, then `ui`/`invoke`/`tick`, then
  `shutdown`. Calls are serialized on one Station worker thread; the UI thread
  never calls into the library.

**Request envelope:**

```json
{"method": "init", "params": {"plugin_id": "pomodoro", "package_dir": "...", "data_dir": "..."}}
{"method": "ui", "params": {}}
{"method": "invoke", "params": {"action": "primary", "value": null, "now_ms": 1790000000000}}
{"method": "invoke", "params": {"action": "run", "value": null, "inputs": {"text": "hello"}, "now_ms": 1790000000000}}
{"method": "tick", "params": {"now_ms": 1790000000000}}
{"method": "shutdown", "params": {}}
```

| Method | Params | Result |
| --- | --- | --- |
| `init` | `plugin_id`, `package_dir`, `data_dir` strings | `null` — load persisted state; `data_dir` is created by Station. |
| `ui` | none | `{"blocks": [...]}` — current screen, no side effects. |
| `invoke` | `action`, optional `value` (number for a field, boolean for a switch, string for an `inputs` commit, absent/null for a button), optional `inputs` (map of every visible input field id to its current text), `now_ms` | `{"blocks": [...]}` — screen after the interaction. The `inputs` map is present only while the screen has an `inputs` block; older plugins never receive it. |
| `tick` | `now_ms` | `{"blocks": [...]}` — screen after advancing timers to host time. |
| `shutdown` | none | `null` — save state and release resources. |

**Response envelope:**

```json
{"ok": true, "result": {"blocks": []}, "effects": []}
{"ok": false, "error": "human-readable message"}
```

`effects` is optional and defaults to empty. A non-screen result for
`ui`/`invoke`/`tick`, an empty or duplicate interaction id, an unknown block or
field, an out-of-range field value, a nested `section` or an unknown effect
rejects the **whole** response; nothing partial is applied. Invalid JSON,
wrong types, a failed response or a stopped worker puts the page into its
error state with **Retry** (which creates a fresh native session). A plugin
that cannot be loaded or initialized is blocked in Settings instead and does
not reach the rail.

### Native screen blocks

The screen is `{"blocks": [...], "header_actions": [...]}`; `header_actions`
is optional and draws the same action items as an `actions` block beside the
page title, with the busy indicator. It uses the four executable-plugin blocks
above (`markdown`, `list`, `status`, `actions`) with the same item types, plus
these host controls:

| Block | Fields | Station draws |
| --- | --- | --- |
| `display` | `value` (required string), `label?` | A large monospace reading with an optional caption. |
| `metrics` | `items`: `{label, value}` strings | A compact row of label/value readouts. |
| `fields` | `items`: `{id, label, value, min, max, suffix?}`; numeric values | Labelled numeric inputs (Station's `InputState` pattern); a committed change sends `invoke` with the field id and number. |
| `switches` | `items`: `{id, label, value}`; boolean values | Kit switch rows; a toggle sends `invoke` with the switch id and boolean. |
| `section` | `title` (required string), `description?`, `blocks` | A host card/section grouping; one level only. |
| `inputs` | `items`: `{id, value, kind?, label?, placeholder?, rows?, mask_toggle?}`; `kind` is `text` (default), `multiline` or `password`; `rows` is 1..=20 for `multiline` only (default 6); `mask_toggle` is boolean for `password` only | Text, mono multiline or masked fields (with an optional show/hide button). Enter submits single-line/password and multiline fields; Shift+Enter inserts a newline in `multiline`. The field id is the action and its current text the `value`; the live text of every input also travels in the `inputs` map of any other action. Blur sends nothing and reverts an unsent edit to the plugin's latest value; a background tick never overwrites a focused dirty field; a response replaces the field (even to clear it) unless the user already typed again. Selector `native-input-<id>`. |
| `choices` | `style`: `segmented` (default) or `list`; `items`: `{id, label, description?, selected?}`; at most one selected | A segmented strip or quiet selection rows. Picking sends `invoke` with the item id and `null`. |
| `gallery` | `items`: `{id, label, description?, selected?, figure?}`; `figure` is `{width, height, rects:[{x,y,width,height}]}` with finite positive size and at most 64 finite non-negative rects; at most one selected | Proportional preview cards; picking sends `invoke` with the item id and `null`. |
| `diagram` | `width`, `height`, `rects` (same figure rules) | A large proportional preview of the same geometry. |
| `log` | `lines`: newest-first strings; `empty?` | A monospace, vertically scrollable box with a height cap; `empty` shows when `lines` is empty. |
| `rows` | `items`: `{id, title, subtitle?, badge?, tone?, selected?, action?, buttons?: [{id, label, disabled?}]}` | Quiet rows with a one-line title, optional subtitle/badge/selected highlight and small trailing text buttons. Clicking a row with `action` sends `invoke {action, value:null}`; a button sends its own id. |

Actions do not receive the live text until they are clicked or the field is
submitted (the `inputs` map travels with the `invoke`), so a plugin cannot
compute an input-dependent `disabled` state while the user types; keep such
actions enabled and validate blank input inside the action. `disabled` is for
state the plugin itself owns (for example Copy when no password is stored).

All interaction ids (`header_actions`, `actions`, `fields`, `switches`,
`inputs`, `choices`, `gallery`, `rows` and row buttons) share one namespace and
must be non-empty and unique across the screen. While an `invoke` is in flight
the interactive controls are disabled; a background tick does not overwrite the
field the user is currently editing. Values return to interactive state after
the response or error. `display`/`metrics` are presentation only; `fields`
values are checked against `min..=max`.

### Effects

`effects` is an ordered list; Station applies it only after the whole response
validates:

- `{"type": "notify", "summary": "...", "body": "...", "severity": "info"}` —
  publish a desktop notification through the kit. `severity` is `info`
  (default), `success` or `error`. Station's general notification focus gate
  does not suppress it.
- `{"type": "alert"}` — play the bundled alert chime at the fixed default
  level through the kit.
- `{"type": "toast", "message": "...", "kind": "info"|"success"|"error"}` — show
  an in-app Station notice (the old tool pages' toasts). `kind` defaults to
  `info`. It is not a desktop notification, ignores the focus gate, and shows
  even while the page is not selected.
- `{"type": "hotkey", "action": "<action id>", "enabled": true|false}` — claim
  or release the system-wide Ctrl+Shift+V for this plugin. While claimed, a
  trigger sends `invoke {action, value: null}` to that plugin and applies its
  screen and effects. A plugin session ending (disabled, removed, crashed,
  quit) or `enabled: false` releases the claim. One plugin can own the binding
  at a time: a second plugin's claim is rejected with a host error toast, and a
  registration failure (for example no Hyprland or the key already taken)
  releases the owner and shows a host error toast. The OS path is kept: Linux's
  Hyprland bind still runs `warp-station --copy-clipboard-password` (a ping to
  the running instance's UNIX socket), and Windows uses `RegisterHotKey`. The
  trigger no longer copies anything itself: the armed plugin action copies and
  posts its own `toast`, so Clipboard Password's copy must work unfocused (Linux
  `wl-copy`, Windows raw clipboard write).

The plugin decides when to request effects (Pomodoro gates them on its own
desktop-notification and alert-sound settings); Station does not invent timer
events. `toast`/`hotkey` requested while the page is hidden still execute.
Platform actions other than `toast` are not effects: a plugin that writes the
clipboard, starts the SnapIt engine or toggles Keep Awake does that work itself
and reports failures on its own screen/toast.

## Logging and debugging

- Station writes daily-rolling logs under `~/.warp/logs/` (files prefixed
  `warp-station-`). The same tracing output goes to stderr when launched from
  a terminal; set `RUST_LOG=debug` for more detail (the default filter is
  `info`).
- Executable plugin `stderr` is drained into the Station log as
  `plugin <id> stderr: ...`; keep `stdout` for protocol frames only. Native
  plugin load, ABI, `init`/screen/effect validation and runtime failures are
  reported in the Station log and in the plugin's Settings/page error state.
- Inspect installed state with `warp-installer packages list` (read-only) or
  by reading `~/.warp/packages.json`; activation choices are in
  `~/.warp/station/settings.json` under `plugins.enabled`. A corrupt registry
  is reported, never silently replaced — repair or restore the file.
- Common messages:
  - `Plugins unavailable` — Station could not read `~/.warp/packages.json`;
    activation stays closed until the file is repaired.
  - `requires missing package(s): <ids>` — install the named package(s) with
    `warp-installer packages on <id>`; enabling stays refused until they are
    installed.
  - `app-backed plugin '<id>' has no built-in adapter` — legacy app-backed
    packages are not runnable; ship an executable or a native library package
    and install it through Warp Installer.
  - A native package blocked by a missing/unsafe library, unsupported
    `abi_version`, failed load or failed `init` shows its specific reason on
    the Plugins row and never reaches the rail. A native screen or runtime
    failure after activation shows on the page with **Retry**.
  - `plugin '<id>' is already installed; remove it first with
    warp-installer packages off plugin:<id>` — Add plugin's duplicate check.
  - `plugin '<id>' is already a known local plugin ...` — `packages off` then
    `packages on plugin:<id>` to reinstall from the recorded local source.
  - `plugin executable ... is missing` / `is not executable` — the installed
    copy no longer matches the manifest or lost its execute bit; reinstall
    the package.
- To observe an executable plugin's environment and requests, set the test
  fixture's mode file or write your own plugin logging to `stderr`; the
  process fixture records every request and start in
  `WARP_STATION_PLUGIN_DATA_DIR/starts.jsonl` and `requests.jsonl`.

## Tests and fixtures

The headless service crate (`crates/warp-station-core`) owns the manifest,
package-view, view/effect-validation and native/process-session tests; the
Pomodoro crate owns timer/state/history/settings tests; the app probes cover
Settings, the rail, pages and lifecycle:

```sh
cargo test --manifest-path crates/warp-station-core/Cargo.toml
cargo test --locked --manifest-path plugins/pomodoro/Cargo.toml
cargo test --locked --test plugin_probe
cargo test --locked --test pomodoro_probe --test settings_probe
cargo test --locked

# quality gates
cargo fmt --all --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --test theme_probe --test family_shapes_probe --test palette_probe -- --test-threads=1
python3 scripts/version.py check
```

Every probe uses a scratch `HOME`/`USERPROFILE` and a scratch package registry
(and a scratch settings file); none touches the developer's `~/.warp`, the
network or a real retired app. The executable plugin fixture is
`crates/warp-station-core/tests/support/plugin_fixture.rs`, compiled once with
the local `rustc`; no fixture binary ships in the repo. It speaks the process
protocol above and writes starts and requests into its data folder. The native
fixture is the dependency-free cdylib source at
`tests/fixtures/native_plugin/`; probes that need a real native library build
it for the host platform (its README lists the plugin-id-selected behaviors
such as `-error`, `-bad-json`, `-unknown-effect`, `-tick-effects` and
`-oversize`; `-invoke-error` exercises Retry recovery).

Useful fixture controls:

- A `fixture-mode` file in the package folder selects behavior:
  `rich-view`, `empty-view`, `bad-view`, `bad-field-view`, `crash-on-ui-once`,
  `hang-on-ui-once`, `bad-view-once`, `bad-field-view-once`,
  `open-window-fail`, `ignore-eof`, `ignore-term`, `chatty-stderr`,
  `spawn-descendant` and `exit-after-reply`.
- `invoke` actions `fail`, `hang`, `crash`, `malformed`, `wrong-id` and
  `oversized` trigger the corresponding protocol failure; `slow` delays the
  answer so probes can observe busy controls. Any other action id is echoed
  in the next view.
- Native probes also exercise package updates/removals, activation, session
  cleanup, timer ticks/effects, the new native blocks/inputs/toast/hotkey
  effects, and the real `plugins/pomodoro` and `plugins/<tool>` artifacts
  (built into private test target directories and loaded from scratch
  packages). The
  app-level probe helpers live in `tests/plugin_probe.rs`,
  `tests/tools_probe.rs`, `tests/settings_probe.rs` and
  `tests/pomodoro_probe.rs`; they build package records directly through
  `warpui_kit_platform::packages` rather than calling a real Installer for the
  Station-side scenarios. `tests/fixtures/native_plugin/` also has a
  `*toolkit*` id mode that renders every new block and emits the new effects;
  `tools_probe` uses scratch `wl-copy`/`dotnet` scripts on PATH so no probe
  touches the real clipboard or CLI.

The end-to-end cross-repo contract (fixture channel → `warp-installer
packages on/off` → Station reads the registry and activation) is covered by
the Installer's CLI tests combined with these Station probes, not by one
networked test.
