# Constraints

Last reviewed: 2026-12-18 by lead

This checkout's quality bar. Every number names the command that produces the
verdict; run all commands from the repository root with the pinned toolchain
(`rust-toolchain.toml`, Rust 1.100, `PATH="$HOME/.cargo/bin:$PATH"`).

## Floor (always enforced, no setup required)

- No new suppression attributes: `#[allow(...)]`, `#![allow(...)]`,
  `#[expect(...)]`, `#[cfg_attr(..., allow(...))]`. Existing annotations stay
  where they are.
- No unfinished stubs: `todo!()`, `unimplemented!()`, or a placeholder
  `Err(_) => {}` where a failure should reach the user.
- No skipped or deleted tests without a reason in the commit message;
  `#[ignore]` needs a reason beside it.
- No secrets, tokens or personal paths in source, tests or fixtures.
- Do not weaken this file or a gate it names to make a change pass.

## Enforced with numbers

| Dimension | Rule | Checked by | Runs at |
| --- | --- | --- | --- |
| Types | Zero compiler errors across the app and all targets | `cargo check --locked --all-targets` | task end, CI |
| Format | The formatter produces no diff | `cargo fmt --all --check` | every edit, CI |
| Lint | Zero warnings from rustc and clippy | `cargo clippy --locked --all-targets -- -D warnings` | task end, CI |
| Tests | Every test target passes, 0 failed | `cargo test --locked` | task end, CI |
| Design tokens | Zero forbidden hand-drawn shell shapes in the app sources | `cargo test --locked --test theme_probe --test family_shapes_probe --test palette_probe -- --test-threads=1` | task end |
| Version | `version.toml` is consistent with the release scripts | `python3 scripts/version.py check` | CI, release |

The lint gate is the external opinion: rustc and clippy judge the code, not
the project's own test suite. The design-token gate is this family's source
scan over `overview.rs`, `window.rs` and the other drawing files; it encodes
the rule that shared shapes and palette/type tokens come from
`warpui-kit-core`, never a local copy.

## Measured, not yet enforced

| Metric | Today | Direction |
| --- | --- | --- |
| Test count (`cargo test --locked -- --list` / `: test$`) | 559 | must not fall |
| Warm full-suite wall time (`cargo test --locked --no-fail-fast`) | 34 s | must not exceed 90 s |
| Coverage of changed lines | not measured — no coverage tool installed | install `cargo-llvm-cov`; start holding the measured value at ≥ 80 % on changed lines |
| Mutation score | not measured | adopt Stryker/cargo-mutants only on changed files before enforcing |

## Exceptions

| ID | Rule | Path | Reason | Owner | Expires |
| --- | --- | --- | --- | --- | --- |
| E1 | existing `#[allow(clippy::too_many_arguments)]` | `src/ui/overview.rs` | pre-existing signature outside this change | lead | 2027-03-18 |

New exceptions need an owner and an expiry no later than 90 days out.
