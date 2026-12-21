# warp-station — agent instructions

Read [`../warp-suite/AGENTS.md`](../warp-suite/AGENTS.md) first. This file adds
only the app-specific facts. The user-facing description is in
[`README.md`](README.md); the deep UI guides are in
[`../warp-suite/docs/agents/`](../warp-suite/docs/agents/).

Read [`CONSTRAINTS.md`](CONSTRAINTS.md) before writing code. Do not weaken it to
make a change pass.

## Shape

Two packages: the app at the root (`src/`, `tests/`) and the headless service
crate `crates/warp-station-core/`. `warp-station-core` must not depend on gpui
or gpui-kit; it takes `warpui-kit-platform` with `default-features = false` so
its tests stay display-free.

## Startup order

Keep this order; each step depends on the previous one. A
`--copy-clipboard-password` launch pings the running instance and exits before
any logging or GPUI startup, then `ipc::try_forward()` exits before logging
touches the same files, then `logging::initialize()` and
`install_panic_hook()` (a desktop launch has no stderr to show a panic), then
`application().run(...)` with the net thread and `Store`, the bootstrap, the
auto-start blocks, the event pump, the once-a-second beat and the window.

## Contracts

- **warp-agent client.** Station speaks protocol 4 to the CLI-owned door at
  `~/.warp/agent/ipc.*`; it never spawns `opencode serve` and never hosts the
  door itself. Background AI (wands, summary, tags, an explicit model refresh)
  resolves the companion `warp-agent-cli` beside the registry's `warp-agent`
  GUI through `warpui_kit_platform::agent` and ensures the headless host; the
  status watcher and passive catalog reads use `Client::connect` and never
  start a host or launch the GUI. Explicit window actions (**Open in Warp
  Agent**, worktree **Chat here**) require both the companion and the GUI,
  ensure the headless host, launch/attach the registered GUI within a bounded
  wait, and send `open-workspace`/`new-chat` (a folder launch opens that
  workspace without a duplicate `open-workspace`; a worktree chat keeps
  `workspace: <checkout folder>`). `gui-required:`/`gui-disconnected:` and a
  window that cannot open are named errors, never false success or a headless
  chat fallback. The titlebar **Open Warp Agent** tile launches/focuses the
  GUI directly and does not require the companion. A folder launch reports
  success once the GUI attaches, assuming the GUI honors its folder argument
  (no duplicate `open-workspace` is sent); titlebar focus relies on the GUI's
  own single-instance behavior. Readiness has two distinct failures: a missing
  `warp-agent-cli` beside the GUI turns background AI off, and readiness or
  window-action copy names `warp-agent-cli` with update/reinstall guidance.
  Readiness only checks that the companion file exists, so a stale companion
  is not detected there; when an action connects, a live old/unknown door is
  refused with restart/update Warp Agent guidance (e.g. "old Warp Agent door
  speaks protocol N"; "unknown process owns the Warp Agent door"), never the
  missing-companion copy.
- **Pomodoro.** The rail section is a live view of the warp-pomodoro door
  (`status`, `start`, `pause`, `reset`, `skip`, `focus`), polled once a second
  only while its section is on screen and the window is active and visible,
  falling back to `state.json`; a closed app reads as "Not running" with no
  error toast. Durations and the cycle live in that app's settings, never here.
- **Notes.** Launch warp-notes with `--store` and an explicit scope: the
  titlebar, the summary and the search hits ask for `--root`, a repo's launcher
  pins `--repo <name>`, a hit adds `--note`.
- **SnapIt.** Reads the same `~/.warp/snapit` files; the packaged
  `warp-snapit.exe` is launched with `--parent <pid>`. The retired .NET
  `Tools.SnapIt.exe` is never started.
- **Shared UI.** Text size and palette come from `~/.warp/ui.json` through
  `warpui-kit-core`; the app stores neither. Do not copy a fixed accent into a
  new app.
- **Settings.** Repo tags live in `settings.json` (`repos.repo_tags`), not in
  the cache. The contract is `../../docs/agents/settings-schema.md`.
- **Automatic tags.** Tags are assigned once, when a repository is first
  added: the scan derives folder, root, language and platform tags, and
  `repos.auto_tag_with_ai` (off by default) adds the README AI tags through
  warp-agent. A rescan never adds, retags or drops a tag on an existing
  repository; afterwards only an Overview edit or the Status card's **Tag with
  AI** action (hidden when the switch or warp-agent is off) changes tags. AI
  tags merge into `repos.repo_tags` beside manual tags, adding only missing
  ones and never removing existing tags. The tag prompt carries the repository
  name and path plus the app's current tag vocabulary, which the model reuses
  before inventing new names. Settings' **Tag all repositories** (same switch
  and warp-agent gate) sends every repository in **one** batch prompt: short
  ids, names, folders, README paths (never README contents) and derived/current
  tags; warp-agent reads the files and answers with one shared vocabulary plus
  per-repository assignments, filling the approval table in one event. A
  bad/partial answer is retried once; a row still missing keeps its current
  tags. **Apply tags** replaces every repository's non-marker tags with the
  derived + assigned set (keeping `favorites`/`archived`) and **Cancel** leaves
  them as they were. The README content-hash cache in
  `~/.warp/station/cache/ai_tags.json` is regenerable.
- **Diff scroll gate.** Every diff surface (Changes, History commit, stash
  sheet, pull request Files/Commits, Azure Files, New PR Files) lets a push
  past the bottom or top edge, after a short rest at that edge, fill a bar
  that names the next or previous changed file in rail order. The bar is a
  loading bar: the wheel fills it, a turn back empties it, and the first/last
  file has no gate in the direction with no neighbour. `n`/`p` on the focused
  diff body take the same step without scrolling. The kit reports the wrapped
  body's scroll range (`DiffScrollHandles::wrapped_scroll`); the rest before
  arming is what keeps a trackpad flick's momentum from turning over.
  The threshold is nine lines (three wheel notches) at the window's line
  height, so the count follows the text size. The step lands on the reading
  edge it was heading for: the next file opens at its top, the previous file
  at its end (the wrapped list via `DiffScrollHandles::scroll_wrapped_to_end`);
  a target still loading its patch lands when the body appears.
- **Changes list keys.** `Space` on a file row stages or unstages it and moves
  the cursor, and the diff, to the next visible file row; on a folder row it
  stages or unstages the subtree and steps past it to the next file. At the
  end of the list the cursor follows the toggled row to its new section.
- **Folder groups.** `repos.group_repos_by_root` groups each repo under the
  folder `repos.group_root_depth` levels above it; scan roots only decide
  membership. A repo outside every root lands in "Other".
- **Automatic refresh.** `repos.auto_refresh_on_focus` and
  `repos.auto_refresh_minutes` run only while a window is focused, through the
  once-a-second beat. Each pass is the local scan plus `refresh_active_tab` and
  never runs a `git fetch`. A hidden tab reloads when it is selected; platform
  tabs still honor the activity freshness TTL. The full 15-minute GitHub/Azure
  sweep is focus-gated, deferred to the first focused tick, and single-flight.
- **Worktrees.** The hidden Worktrees tab asks only for the cheap listing
  (paths and labels, no per-checkout status probe), reused for 30 seconds and
  forced by an explicit refresh. A burst of selection changes coalesces to the
  newest repository's listing. Selecting the tab asks for the full probed rows.
  Merge actions and worktree removals/prunes take the repository lock.
- **Stashes.** The Changes toolbar's Stash button is always present, carries
  the parked count, and opens the Stash sheet; it never pushes by itself. A
  stash entry is identified by its commit OID, never its shifting
  `stash@{n}`: details, rail summaries and file patches read on demand and are
  not part of the workspace load, while pop/apply/drop resolve the live
  reference from the OID at the moment the verb runs. The composer supports a
  message and Include untracked (on by default); the sheet's files follow the
  app-wide `files.tree_view` switch. A conflicting apply or pop is never a
  success: git writes the conflict to stdout and keeps the entry, so the
  outcome carries the unmerged paths, the resolver opens on that repository
  (or a toast offers Open conflicts), and the conflict persists as an
  unmerged-only session with no Continue or Abort. Staging the last unmerged
  path ends that session; Continue/Abort remain exclusive to stopped
  operations.
- **Pipelines follow.** `Store::check_run_follow` re-reads the open run every
  13 s on GitHub and 20 s on Azure, and the run list every 90 s. The measured
  costs and rate-limit reserve are in the commit that set the cadence: **do not
  tighten it or poll a hidden tab without redoing that budget**.
  `workflow.watch_in_background` is the one deliberate exception.
- **Keyboard and titles.** List keys belong to the focused pane; the window
  delegates only while it owns the focus itself. `pane_nav` carries
  `←`/`→`/`Tab` between the lists on screen, never wrapping. The OS title
  carries `Store::activity()`. The family rules are
  `../../docs/agents/design-system.md` (`## Keyboard navigation`, `## Motion`).

## Tests

`cargo test -p warp-station` runs the app's probes. The service crate is not a
workspace member of the root package; run its tests with
`cargo test --manifest-path crates/warp-station-core/Cargo.toml` (or from that
directory). `changes_probe` and `git_parity` read this repository's own
history, so run them from a full clone. Probes that write settings use a
scratch `HOME`/`USERPROFILE` and a lock; `WARP_STATION_IPC_DIR` redirects the
single-instance endpoint. Probes that touch the AI surface or a window action
install a fake `warp-agent` GUI with the companion `warp-agent-cli` beside it
in the scratch registry; probes that do not touch the AI surface (About,
approval) install neither. No probe launches a real Warp Agent. The env hooks
are read once at window construction and are listed in
[`../warp-suite/docs/agents/testing-and-captures.md`](../warp-suite/docs/agents/testing-and-captures.md).

The shared build cache and the `.cargo/config.toml` kit override are in
[`local-setup.md`](../warp-suite/docs/agents/local-setup.md).

## Platform notes

- Linux: the `--copy-clipboard-password` hotkey payload, `notify-send`,
  FreeDesktop autostart.
- Windows: SnapIt auto-start, keep-awake, WinRT toasts, the installer and the
  generated asset table. The packaged exe hides the console with the
  `windows_subsystem` attribute; debug builds keep it.

## Do not

- Add `gpui`/`gpui-kit` to `warp-station-core`.
- Move `ipc::try_forward` after logging; a second launch would then write the
  same files.
- Change the door protocol without updating warp-agent in the same commit.
- Hand-roll the theme bootstrap or add an accent picker. Read the live palette
  and pass `current_ramp().accent_colors()`.
- Add a per-app build script or installer; the warp-installer engine and its shared
  installer template own those.
