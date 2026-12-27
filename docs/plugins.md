# Station plugins

Warp Station runs local plugins as separate processes and draws the
declarative page they describe. This guide is for plugin authors and for
operators installing packages on a machine. The approved contracts are
[SPEC.md](../SPEC.md) (plugin V1) and
[SPEC-installer-packages.md](../SPEC-installer-packages.md) (Installer-owned
installation); this page explains how the two halves fit together today.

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
| `~/.warp/station/plugin-data/<id>/` | The plugin's private data directory. Station creates it before launching and never removes it on disable or package removal. |
| `~/.warp/apps.json` | The suite app executable registry, written by Warp Installer; Station only reads it. |
| `~/.warp/pomodoro/` | warp-pomodoro's own data (settings, history and the snapshot Station falls back to). Not managed by Station. |

The registry record for a package carries its canonical id, kind, name,
version, platform, source, owned absolute `files`, the current-platform
`executable` when it has one, `install_dir` for a plugin
(`~/.warp/station/plugins/<id>/`) and its canonical `requires`. It has no
enabled field. `local_sources` keeps the reinstallable `local-build` and
`local-plugin` folders even after the installed record is removed, which is
why `packages on` can bring a local plugin back after `packages off`.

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
  - A healthy plugin with no saved choice is **off**, except Pomodoro.
  - Enabling a plugin with a missing required package or with no available
    runtime is refused with the reason and writes nothing. A row that is
    blocked and off has its switch disabled.
  - The switch writes `plugins.enabled["<id>"] = true|false` in
    `settings.json`, preserving every unknown key and the legacy Pomodoro
    flag. The choice survives package removal and is re-applied when the
    package returns.
  - Enabling adds the rail entry; it does **not** start a process. A
    third-party plugin's process starts when its page is first selected.
    Disabling stops the managed process, removes the rail entry and parks
    polling; re-enabling brings the rail entry back without starting a
    process until the page is selected again.
    - A removed active package's process is stopped, and its rail entry and
      page disappear on the next refresh (or immediately on the next beat).
    - If a required package disappears, a plugin that was active becomes
      blocked, its process stops and the row shows the missing packages.
  - The Plugins section has **no Remove action**. Removal is
    `warp-installer packages off <package-id>`.
- **Settings → Suite apps** holds activation for installed app packages that
  Station has a switch for: **Enable warp-notes** when `app:warp-notes` is
  installed and **Start SnapIt automatically** on Windows when
  `app:warp-snapit` is installed. A row exists only while its app package is
  installed. The saved preferences (`warp_notes.enable_warp_notes`,
  `snapit.auto_start`) survive removal and reapply when the package is
  installed again. Apps without a Station activation surface stay installed
  packages with no row. The old **Enable Pomodoro** row is gone.
- **Add plugin** (in Settings → Plugins) is the one place Station installs
  something. See [Local plugin folders](#local-plugin-folders-add-plugin).

### Pomodoro

Pomodoro is the first-party plugin package `plugin:pomodoro`:

```json
{
  "schema_version": 1,
  "id": "pomodoro",
  "name": "Pomodoro",
  "description": "Focus timer",
  "version": "1.0.0",
  "requires": ["app:warp-pomodoro"],
  "window": true
}
```

It declares no executable: the package is **app-backed**, its runtime is
Station's built-in Pomodoro adapter, and its required app package
`app:warp-pomodoro` is installed by the Installer as a dependency:

```sh
warp-installer packages on plugin:pomodoro     # installs plugin:pomodoro and app:warp-pomodoro
warp-installer packages off plugin:pomodoro    # leaves app:warp-pomodoro installed unless removed separately
```

If you want both gone, remove the plugin first
(`packages off plugin:pomodoro`), then remove the app;
`packages off app:warp-pomodoro` is refused while `plugin:pomodoro` still
requires it.

The switch is in Settings → Plugins. The page itself is Station's rich
Pomodoro page, not the generic declarative renderer: the countdown, phase,
cycle dots, daily/weekly focus counts, Start/Pause, Skip, Reset, **Open
Pomodoro**, the `warp-pomodoro` door and the `~/.warp/pomodoro` data path are
unchanged. Selecting the rail entry is passive — it reads status and does not
start `warp-pomodoro`; Start or Open runs the existing launch path. Turning
the plugin off hides the rail entry, parks polling, falls back to Repositories
if the page was selected, and does **not** kill a running `warp-pomodoro`. If
`app:warp-pomodoro` is missing, the plugin is blocked, cannot be enabled and
owns no runtime.

### Legacy and removed behavior

Existing settings keep their meaning:

- `plugins.enabled` (bare plugin id → bool) is the activation map. An explicit
  `true`/`false` always wins.
- `pomodoro.enable_pomodoro` is the legacy preference for Pomodoro. For
  `pomodoro`, when `plugins.enabled.pomodoro` has no entry, Station reads
  `pomodoro.enable_pomodoro`; if that is absent too, Pomodoro is **on**. The
  old key is left in `settings.json`, preserved across saves, and is no longer
  shown in Settings. The first flip of the Pomodoro switch writes
  `plugins.enabled.pomodoro`; flipping it back to on writes an explicit
  `true`, which also wins over a legacy `false`.
- The retired V1 `plugins.installed` list is ignored. Nothing reads it for
  installed state (that comes only from `~/.warp/packages.json`); if present
  it is carried through saves as an unknown key.
- The Suite apps **Enable Pomodoro** row (and the old fixed Pomodoro rail
  routing) is removed; Pomodoro's activation switch is the row in Plugins.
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

A plugin package is a folder whose root contains `plugin.json` and, for a
standalone plugin, its platform executable and any assets. It is installed as
a complete self-contained folder under `~/.warp/station/plugins/<id>/`.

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

App-backed plugin (manifest-only; the runtime comes from Station):

```json
{
  "schema_version": 1,
  "id": "pomodoro",
  "name": "Pomodoro",
  "description": "Focus timer",
  "version": "1.0.0",
  "requires": ["app:warp-pomodoro"],
  "window": true
}
```

### `plugin.json` fields

| Field | Required | Rule |
| --- | --- | --- |
| `schema_version` | yes | Only `1` is accepted; any other version is rejected with a clear error. |
| `id` | yes | Lowercase ASCII slug: `a-z`, `0-9`, single hyphens, no leading/trailing hyphen, at most 40 characters. Bare id; the package registry stores it as `plugin:<id>`. `pomodoro` is reserved for the first-party package. |
| `name` | yes | Trimmed, non-empty display name for the rail and page title. |
| `description` | no | Defaults to empty; trimmed; shown under the page title. |
| `version` | yes | Trimmed, non-empty version text. It is displayed and recorded; Station does not use it for update decisions. |
| `executable` | no | Object keyed `linux` and `windows` with package-relative file paths. Required to have the current platform's key when the field is present. Omit it for an app-backed plugin. |
| `requires` | no | Array of canonical package ids (`app:<slug>` or `plugin:<slug>`). No duplicates and no self-reference (`plugin:<own-id>`). Required to be non-empty when `executable` is omitted. |
| `window` | no | Defaults to `false`. `true` adds **Open window** to the page header and lets Station send `open_window`. |

Unknown top-level manifest fields are ignored for forward compatibility. The
manifest never describes UI; the plugin sends its UI at runtime.

**`executable` rules.** When `executable` is declared, the current platform's
key must exist (`linux` on Linux, `windows` on Windows — other platforms are
not supported). Each declared path must be relative, must not start with `/`,
`\` or a drive letter, must not contain a `..` segment, and must stay inside
the package. The current platform's file must exist inside the package after
symlinks are resolved, be a regular file and, on Unix, carry an execute bit.
Omitted `executable` with a non-empty `requires` makes the package
**app-backed**.

**`requires` rules.** Use canonical `app:<slug>` / `plugin:<slug>` ids.
Requirements are package ids, not folder paths. A plugin cannot require
itself; duplicates are rejected. The Installer rejects dependency cycles when
publishing and installing. Station combines the manifest's `requires` with
the record's `requires` when checking activation, so a stale record cannot
hide a missing dependency. Every required package must be installed; a
missing one blocks activation and names the package. Removing a required
package is refused by the Installer while an installed package still
requires it.

An **app-backed** plugin's runtime code is Station's built-in adapter for its
id. Station has one such adapter today: `pomodoro`. Any other app-backed
plugin is shown but cannot be enabled — Station reports that the app-backed
plugin has no built-in adapter and starts nothing. A local plugin added
through Add plugin cannot use the reserved `pomodoro` id. A standalone plugin
may also declare `requires`; it activates only when both its executable is
valid and all required packages are installed.

### Package files and archives

- When the Installer builds or installs from a **git checkout**, the package is
  its tracked files only: ignored/untracked files and any `.git` entry are
  excluded, and `plugin.json` plus a declared executable must be tracked.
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
- The Installer's package entry `[plugins.<name>].requires` in `suite.toml`
  must match the manifest's `requires` (order aside). Local Add plugin does
  not publish anything to a channel; a publisher workflow for a local folder
  is out of scope for this release.

## Local plugin folders (Add plugin)

Settings → Plugins → **Add plugin** takes a folder path (typed or chosen with
**Browse…**) whose root holds `plugin.json`, then:

1. Canonicalizes the folder and validates `plugin.json` with the same rules as
   above. The `pomodoro` id is refused.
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
activation alone. Nothing starts until the rail entry is selected. A local
plugin that requires a missing package, or an app-backed local plugin with no
adapter, cannot be activated and therefore rolls back with the reason.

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

## Runtime protocol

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

### Declarative view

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

## Logging and debugging

- Station writes daily-rolling logs under `~/.warp/logs/` (files prefixed
  `warp-station-`). The same tracing output goes to stderr when launched from
  a terminal; set `RUST_LOG=debug` for more detail (the default filter is
  `info`).
- Plugin `stderr` is drained into the Station log as
  `plugin <id> stderr: ...`. Keep `stdout` for protocol frames only.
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
  - `app-backed plugin '<id>' has no built-in adapter` — ship an executable
    for the current platform (only the first-party `pomodoro` id has an
    adapter).
  - `plugin '<id>' is already installed; remove it first with
    warp-installer packages off plugin:<id>` — Add plugin's duplicate check.
  - `plugin '<id>' is already a known local plugin ...` — `packages off` then
    `packages on plugin:<id>` to reinstall from the recorded local source.
  - `plugin executable ... is missing` / `is not executable` — the installed
    copy no longer matches the manifest or lost its execute bit; reinstall
    the package.
- To observe a running plugin's environment and requests, set the test
  fixture's mode file or write your own plugin logging to `stderr`; the
  fixture records every request and start in
  `WARP_STATION_PLUGIN_DATA_DIR/starts.jsonl` and `requests.jsonl`.

## Tests and fixtures

The headless service crate (`crates/warp-station-core`) owns the manifest,
package-view, view-validation and process-session tests; the app probes cover
Settings, the rail, pages and lifecycle:

```sh
cargo test --manifest-path crates/warp-station-core/Cargo.toml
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
network or a real `warp-pomodoro`. The plugin process is the test-only
fixture `crates/warp-station-core/tests/support/plugin_fixture.rs`, compiled
once with the local `rustc`; no fixture binary ships in the repo. It speaks
the protocol above and writes starts and requests into its data folder.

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
- The app-level probe helpers live in `tests/plugin_probe.rs`,
  `tests/settings_probe.rs` and `tests/pomodoro_probe.rs`; they build
  package records directly through `warpui_kit_platform::packages` rather than
  calling a real Installer.

The end-to-end cross-repo contract (fixture channel → `warp-installer
packages on/off` → Station reads the registry and activation) is covered by
the Installer's CLI tests combined with these Station probes, not by one
networked test.
