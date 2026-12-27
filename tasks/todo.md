# Task List: Pomodoro Native Plugin

Source spec: [SPEC-pomodoro-native-plugin.md](../SPEC-pomodoro-native-plugin.md) (delta)
Plan: [tasks/plan.md](plan.md)
Tarih: 2026-12-27
Durum: uygulama tamamlandı (2026-12-27)

## Phase 1 — Native contract, Pomodoro crate and Installer packaging

## Task 1: Add the native plugin contract and runtime to `warp-station-core`

**Description:** Extend the gpui-free core with the native plugin manifest fields,
runtime resolution, C ABI loader/worker, JSON request/response and effect/screen
validation, private library cache staging, and package/activation views. Keep the
existing process-plugin runtime intact.

**Acceptance criteria:**
- [x] `plugin.json` accepts `library` (platform paths) and `abi_version: 1`; runtime sources are mutually exclusive (`executable` / `library` / app-backed `requires`); `window: true` is rejected for native; unsafe relative library paths are rejected with clear errors; `library`-only manifests with empty `requires` are valid.
- [x] Installed package view exposes runtime kind and resolved library path; native packages do not require `app:warp-pomodoro`; activation fails clearly on missing library, ABI mismatch or invalid manifest.
- [x] Local `validate_local_install` rejects native library manifests; process-plugin validation remains unchanged.
- [x] Native runtime exposes a serial worker/session API for `init`, `ui`, `invoke`, `tick`, `shutdown`; loads from a private `plugin-cache/<id>/...` copy; checks the exported ABI version; calls `warp_plugin_free` correctly; rejects responses over 8 MiB; never calls FFI on the UI thread.
- [x] Native screen schema and effects are strictly validated (closed block/field sets, duplicate ids, range/type checks, section nesting, unknown effects rejected); invalid responses produce no partial view/effect.
- [x] Unit tests cover all manifest/runtime/screen/effect/cache/error cases; `warp-station-core` remains gpui-free.

**Verify:**
- `cargo test --manifest-path crates/warp-station-core/Cargo.toml`
- `cargo clippy --locked --manifest-path crates/warp-station-core/Cargo.toml --all-targets -- -D warnings`
- `cargo fmt --manifest-path crates/warp-station-core/Cargo.toml --check`

**Dependencies:** None.

**Files:** `crates/warp-station-core/Cargo.toml`, `crates/warp-station-core/src/plugin/{mod,manifest,packages}.rs`, new native module files, `crates/warp-station-core/src/paths.rs` (cache root), tests.

## Task 2: Move/build the Pomodoro native plugin crate under `plugins/pomodoro`

**Description:** Port the timer, settings, history and state logic from the old
`warp-pomodoro` application into a standalone Station-repo cdylib. It has no
gpui/window/door code, returns the native screen schema and effects, persists in
the plugin data directory, and starts clean (no old data migration).

**Acceptance criteria:**
- [x] `plugins/pomodoro` is a Cargo cdylib crate with its own lockfile, `plugin.json` (`library` paths, `abi_version: 1`, no `requires`/`window`) and no gpui/kit/network dependency.
- [x] Timer behavior matches the old app for phases, Start/Pause/Reset/Skip, auto-start, settings changes/clamps, long-break cycle, and history counts (Today/Last 7 days, max 500 Focus sessions).
- [x] Same-day state restores phase/remaining/cycle/running; previous-day state resets to paused Focus with cycle 0; a continuously running session across midnight is not reset; state writes on edges and shutdown.
- [x] Screen output uses the native schema (`status`, `display`, `metrics`, `actions`, `fields`, `switches`, `section`) and emits `notify`/`alert` only on natural phase ends when the matching setting is enabled; custom sound/volume, History screen, reduce-motion and ring are absent.
- [x] C ABI exports (`warp_plugin_abi_version=1`, `warp_plugin_call`, `warp_plugin_free`) handle init/ui/invoke/tick/shutdown, catch panics, enforce UTF-8 JSON envelopes, and reject malformed requests.
- [x] Crate tests cover the timer/state/history/settings/effects/screen/ABI boundary; no test touches real `~/.warp`.

**Verify:**
- `cargo test --locked --manifest-path plugins/pomodoro/Cargo.toml`
- `cargo clippy --locked --manifest-path plugins/pomodoro/Cargo.toml --all-targets -- -D warnings`
- `cargo fmt --manifest-path plugins/pomodoro/Cargo.toml --check`

**Dependencies:** None (implement against the approved spec/ABI).

**Files:** `plugins/pomodoro/Cargo.toml`, `plugins/pomodoro/Cargo.lock`, `plugins/pomodoro/plugin.json`, `plugins/pomodoro/src/**`.

## Task 3: Add native plugin build/packaging and suite/app migration to Warp Installer

**Description:** Teach `warp-installer` the native plugin manifest and package
build path. A plugin source may reference an app checkout (`app` + `path`). For a
`library` manifest, build its single cdylib target and package only `plugin.json`
plus the current-platform library; remove the `warp-pomodoro` app pin and the
`app:warp-pomodoro` dependency, and point `plugin:pomodoro` at the Station
checkout.

**Acceptance criteria:**
- [x] Plugin pins support `app = "<app>"` + `path` (inside `apps/<app>`), mutually exclusive with `repo`; missing checkout gives a clear `warp-installer setup` error; `setup` does not need a separate Pomodoro checkout.
- [x] Installer manifest parsing accepts `library` + `abi_version` with the same validation as Station; library files are validated after build/install (regular file, inside package, no exec bit required); build emits only the manifest and library in the payload; source/Cargo files are not packaged.
- [x] Build uses the source Cargo package's single cdylib target, host release mode, shared suite target/toolchain and locked deps; archive name/path, digest, retention, fingerprint, channel publish, suite bundle and `packages on/off` work with the native package.
- [x] `[apps.warp-pomodoro]` is removed; `[plugins.pomodoro]` uses `app = "warp-station"`, `path = "plugins/pomodoro"`, `requires = []`; `app:warp-pomodoro` is no longer produced or required; local Add plugin native rejection is aligned in docs/tests.
- [x] Installer/core tests cover native manifest rules, app-source resolution, native build/package/publish/install and app-pin removal; existing process-plugin and app flows remain green.

**Verify:**
- `cargo test -p warp-installer`
- `cargo test -p warpui-kit-platform`
- `cargo clippy -p warp-installer --all-targets -- -D warnings`
- `cargo clippy -p warpui-kit-platform --all-targets -- -D warnings`
- `cargo fmt --all --check` (repo-wide issues not caused by this change documented if any)
- `cargo build -p warp-installer`
- `warp-installer build --plugin pomodoro` on a prepared checkout (smoke)

**Dependencies:** None (may run in parallel with Tasks 1–2).

**Files:** `warp-suite/suite.toml`, `tools/warp-installer/src/engine/{config,plugins,build,package,install,channel,suite,cli}.rs` as needed, installer tests, docs/agents/delivery.md, docs/agents/settings-schema.md, README.

## Phase 2 — Station host integration

## Task 4: Wire native sessions into the Station Store and activation lifecycle

**Description:** Store reconciles active native plugins at startup and on package/
activation changes: load through the core native session, run the background tick
on a worker, apply effects, shut down/unload on disable/remove/update/quit, and
surface load/init/call errors as activation/page errors. Remove the built-in
Pomodoro adapter and app dependency path.

**Acceptance criteria:**
- [x] Active native plugins load on activation without waiting for page selection; `init` and initial `ui` run; tick runs about once per second regardless of page visibility/focus, only while active and Station is running.
- [x] The native view/effects are delivered to the app; `notify`/`alert` effects use kit APIs and are not blocked by Station's general notification focus gate.
- [x] Disable, package removal and replacement shut down the old worker/session, save state, clear cache, and load the new version; Windows package files are not locked; plugin data survives.
- [x] Load/ABI/init/malformed-response errors block or report explicitly; Retry can recreate the session; one plugin failure does not kill Station or other plugins.
- [x] `pomodoro_active`/activation no longer needs `app:warp-pomodoro` or a built-in adapter; process-plugin sessions still work; legacy `pomodoro.enable_pomodoro` fallback and first-party default remain.
- [x] Store/runtime tests cover load, ticks, effects, hot update/remove, disable/enable, shutdown and error paths using a native fixture or injectable session.

**Verify:**
- `cargo test --locked`
- `cargo test --locked --manifest-path crates/warp-station-core/Cargo.toml`
- `cargo clippy --locked --all-targets -- -D warnings`
- `cargo fmt --all --check`

**Dependencies:** Task 1.

**Files:** `src/store/plugins.rs`, `src/store/mod.rs` as needed, `crates/warp-station-core/src/plugin/packages.rs`/native API integration; tests.

## Task 5: Implement the native screen renderer and host controls

**Description:** Extend Station's plugin UI to render native plugin screens with
Station-owned controls, keeping the process-plugin page unchanged. Add reusable
host controls for `display`, `metrics`, `fields`, `switches` and `section`, reusing
existing buttons, status, Markdown/list renderers, `InputState`, kit switch rows,
`theme`/`shell` tokens and `debug_selector` conventions.

**Acceptance criteria:**
- [x] Native screen page handles `status`, `display`, `metrics`, `actions`, `fields`, `switches`, `section` (+ shared `markdown`/`list`) with validation from core; unknown/partial views show an explicit error.
- [x] Action clicks, field commits and switch toggles send `invoke` with correct action ids/values; controls are disabled while an invoke is in flight; field editing survives background tick refreshes until commit.
- [x] Page shows loading/error/Retry for native sessions; opening a page requests/uses an up-to-date native view; hidden pages still receive ticks/effects via Store.
- [x] Reused controls use existing `theme`/`shell`/kit components; no new arbitrary colors/widgets; debug selectors and accessibility labels are present.
- [x] Renderer tests/probes cover every block type, field editing/busy state, error state and interaction dispatch.

**Verify:**
- `cargo test --locked`
- `cargo test --locked --test plugin_probe`
- `cargo test --locked --test theme_probe --test family_shapes_probe --test palette_probe -- --test-threads=1`
- `cargo clippy --locked --all-targets -- -D warnings`
- `cargo fmt --all --check`

**Dependencies:** Tasks 1, 4.

**Files:** `src/ui/plugins.rs`, new host-control module(s), `src/ui/window.rs` as needed, tests.

## Task 6: Move Pomodoro to the generic plugin page and remove old surfaces

**Description:** Remove the built-in `PomodoroPage`, the old door client, and the
Pomodoro app-backed adapter/routing. Route the first-party Pomodoro rail entry to
the generic native plugin page, preserving the rail position/timer icon,
`rail-pomodoro` and `WARP_STATION_PAGE=pomodoro` behavior. Update Plugins/Suite
apps rows and settings docs behavior.

**Acceptance criteria:**
- [x] No `src/ui/pomodoro.rs`, `crates/warp-station-core/src/pomodoro.rs` door client, built-in Pomodoro adapter, or `app:warp-pomodoro` dependency remains in Station.
- [x] Pomodoro native plugin appears at the old rail position with timer icon, activates via Plugins and opens the generic native screen page; disabled/inactive/missing states fall back correctly; `rail-pomodoro` and `WARP_STATION_PAGE=pomodoro` work.
- [x] Old rich page selectors are replaced by generic native screen selectors; tests/probes are updated; no "Open Pomodoro", mini card, ring, or separate window.
- [x] Process plugins and other rail/settings surfaces are unchanged; design-token gates pass.

**Verify:**
- `cargo test --locked`
- `cargo test --locked --test pomodoro_probe --test settings_probe`
- `cargo clippy --locked --all-targets -- -D warnings`
- `cargo fmt --all --check`

**Dependencies:** Tasks 1, 4, 5.

**Files:** `src/ui/pomodoro.rs` (delete), `src/ui/window.rs`, `src/ui/plugins.rs`, `src/ui/settings.rs`, `crates/warp-station-core/src/pomodoro.rs` (delete), `crates/warp-station-core/src/lib.rs`, tests.

## Phase 3 — End-to-end verification and close-out

## Task 7: Add native fixture, integration probes and update existing tests

**Description:** Build a small test-only native fixture crate and add/update
Station probes for the full native lifecycle and Pomodoro behavior using the real
plugin crate as an integration check. Update or replace old Pomodoro/door tests
without reducing coverage or test count.

**Acceptance criteria:**
- [x] Fixture native library is built for the host platform in tests and covers valid/error/unknown/effect/long response/slow response scenarios; no real `~/.warp`, network or real user data.
- [x] Probes cover activation/rail/page rendering, all control interactions, background tick + effect delivery, state resume/new-day reset/clean start, package hot update/uninstall, error + Retry, local Add rejection, and process-plugin regression.
- [x] A probe loads the real built `plugins/pomodoro` artifact from a scratch package and verifies timer/screen/effects end to end.
- [x] Old rich-page/door tests are updated/removed only with equivalent new coverage; test count does not fall; full Station and core suites pass.

**Verify:**
- `cargo test --locked`
- `cargo test --locked --manifest-path crates/warp-station-core/Cargo.toml`
- `cargo test --locked --test plugin_probe`
- `cargo test --locked --test pomodoro_probe --test settings_probe`
- `cargo clippy --locked --all-targets -- -D warnings`
- `cargo fmt --all --check`

**Dependencies:** Tasks 2, 4, 5, 6.

**Files:** `tests/fixtures/native_plugin/**`, `tests/plugin_probe.rs`, `tests/pomodoro_probe.rs`, `tests/settings_probe.rs`, `tests/common/**`.

## Task 8: Update documentation and close out spec/plan state

**Description:** Update Station and suite documentation for native plugins, the
new Pomodoro path/runtime, clean-start data path, plugin cache, package build/
source changes, and the retired app. Mark the delta spec implemented when
behavior is verified; update plan/todo status.

**Acceptance criteria:**
- [x] `docs/plugins.md` documents manifest `library`/`abi_version`, native ABI, methods, screen blocks/effects, lifecycle, cache and Add plugin restriction; process plugin docs remain.
- [x] README/docs/settings-schema no longer describe `warp-pomodoro` app or `~/.warp/pomodoro` as current; describe plugin data/cache paths and `plugin:pomodoro` native package.
- [x] Warp Suite installer docs/README describe app-sourced native plugins, build payload, no `app:warp-pomodoro`; delivery docs are consistent.
- [x] `SPEC-pomodoro-native-plugin.md` status reflects implementation; tasks/plan and timeline are updated.

**Dependencies:** Tasks 7 (and docs can be drafted alongside).

**Verify:** Markdown/link checks, grep for stale `warp-pomodoro` app/legacy data references, `python3 scripts/version.py check` / suite version checks, review of changed docs.

## Task 9: Run final gates and review

**Description:** Run full quality gates in both repositories, build the native
plugin package, smoke-install/activate in a scratch environment where feasible,
review the final diff against the spec, and close the timeline/task tree.

**Acceptance criteria:**
- [x] Station: fmt, clippy, app tests, core tests, plugin crate tests, design-token probes and version check pass.
- [x] Suite: installer + kit tests, clippy, fmt (with any pre-existing unrelated failures documented), build and native plugin build smoke pass.
- [x] Test count has not fallen; no new `#[allow]`/stub/skipped tests; no unintended unrelated changes.
- [x] Final diff matches spec boundaries (no old app/door/legacy data usage; no third-party native support; no custom sound/history/ring).
- [x] Değişiklik özeti, doğrulama sonuçları ve kalan/elle yapılacak adımlar (ör. uzak repo emekliliği/kanal temizliği) kullanıcıya raporlanmaya hazır.

**Dependencies:** Tasks 7, 8.

**Verify:** All commands in the Commands sections of the delta spec; diff review; scratch smoke.

## Close-out notes

- **Station:** `cargo test --locked` passed (705 tests across the root targets), core tests passed (498), plugin crate tests passed (89), plus fmt, clippy, design-token probes and `scripts/version.py check`. The pre-delta core baseline was lower; the only count reduction relative to the mid-work T1 total is the 10 tests deleted with the retired `warp_station_core::pomodoro` door client. No new `#[allow]`/ignore/stub was added.
- **Warp Suite:** `warp-installer` 165 tests (61 lib + 13 cli + 44 packages + 47 plugins), `warpui-kit-platform` 153 tests (+2 doctests, 1 pre-existing ignored), `warpui-kit-core` tests, clippy and fmt passed; installer build and version check passed. Native plugin package build was smoke-tested from a temporary committed Station checkout (payload = `plugin.json` + library).
- **Manual/residual release steps:** Changes are uncommitted in both repos. A direct `warp-installer build --plugin pomodoro` from a dirty working tree is refused by the existing tracked-manifest rule; commit/tag the Station changes before building from the real checkout. The retired `warp-pomodoro` remote repo, its entries in already-published channel manifests, and the installed `app:warp-pomodoro` package on existing machines are deliberately left for separate release/Installer cleanup (see spec Out of Scope). A new kit release/tag is needed for the kit About/registry cleanup to reach apps pinned to a kit tag.
