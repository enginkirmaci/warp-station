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
cargo test           # unit tests, live git parity checks and headless UI probes
```

The first build fetches GPUI and its dependencies and takes a while. It needs
the usual Wayland/Vulkan development packages.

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
- **The Pomodoro page** is a live view of the sibling
  [warp-pomodoro](https://github.com/enginkirmaci/warp-pomodoro) timer: the
  countdown, phase, cycle dots and the day's focus counts, with Start/Pause and
  Reset driving that app over its door. Its durations, history and
  notifications live there, never here.
- **Worktrees** for a repository are listed with their branch, path,
  uncommitted count and distance from upstream; a chat can be started inside
  one by opening the Warp Agent window on that checkout and sending one
  `new-chat` call for the checkout folder.
- **Keyboard-first**: `?` opens the shortcut sheet, `Shift`+letter launches an
  app, and every list's right edge drags.

## Where it keeps its files

Everything lives under `~/.warp`:

| Path | What |
| --- | --- |
| `~/.warp/station/settings.json` | this app's versioned settings |
| `~/.warp/station/cache/` | the repository and model caches (disposable) |
| `~/.warp/station/cache/ai_tags.json` | the README AI-tag cache, keyed by README content hash (regenerable) |
| `~/.warp/station/assistant/` | the prompt templates |
| `~/.warp/logs/` | the suite's shared rolling logs |
| `~/.warp/snapit/` | the SnapIt settings and layouts, shared with warp-snapit |
| `~/notes` | the notes store, shared with warp-notes |

Repo tags live in `settings.json`, so the cache is disposable. These paths are
the current layout; the app reads and writes only them and leaves older
locations untouched.

## License

GPL-3.0. See [LICENSE](LICENSE).
