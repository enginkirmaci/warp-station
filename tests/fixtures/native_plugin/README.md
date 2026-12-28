# Native plugin test fixture

A dependency-free `cdylib` used only by Station's native-plugin probes and
tests. It implements the ABI v1 C surface (`warp_plugin_abi_version`,
`warp_plugin_call`, `warp_plugin_free`) and returns a screen that exercises the
shared blocks plus `display`, `metrics`, `fields`, `switches` and `section`.

The native-plugin probes build this crate themselves through
`build_test_library` in `tests/common/mod.rs`: they run
`cargo build --release --locked --offline --manifest-path
tests/fixtures/native_plugin/Cargo.toml --target-dir
<CARGO_TARGET_TMPDIR>/native-fixture-target` once per probe process and read
the library from that private target directory. No manual build step is needed
before running the tests.

To build it manually for inspection only, run:

```sh
PATH="$HOME/.cargo/bin:$PATH" cargo build --release --locked \
  --manifest-path tests/fixtures/native_plugin/Cargo.toml
```

The artifact is `target/release/libwarp_native_fixture.so` on Linux and
`target/release/warp_native_fixture.dll` on Windows. The probes do not read
that path; they copy their private-target build into a scratch plugin package
under the manifest's `library` path. Never install the fixture into a real
`~/.warp`.

Behavior is selected by the plugin id in the `init` request:

| Plugin id suffix | Behavior |
| --- | --- |
| (anything else) | Normal stateful screen and actions (`increment`, `decrement`, `notify`, `alert`, `count` field, `enabled` switch). |
| `-error` | `init` succeeds; screen calls return `ok:false`. |
| `-init-error` | `init` returns `ok:false`. |
| `-bad-json` | `init` succeeds; screen calls return non-JSON. |
| `-unknown-effect` | Valid screen plus `{"type":"bogus"}` effect. |
| `-invoke-error` | `init`, `ui` and `tick` succeed; every `invoke` returns `ok:false` (so a retry recovers the initial screen). |
| `-tick-effects` | First `tick` emits one notify and one alert effect. |
| `-oversize` | Screen response is larger than 8 MiB. |
| `-empty` | Valid empty screen. |
| `-slow` | Screen calls sleep ~120 ms before answering. |
| contains `toolkit` | Renders every new native block (`header_actions`, `inputs`, segmented/list `choices`, `gallery`, `diagram`, `log`, `rows`) and emits `toast`/`hotkey` effects; `toolkit-run` echoes the `inputs` map into the log, `toolkit-slow` sleeps 500 ms, input ids `text`/`note`/`secret` commit on Enter. |

The fixture is test code, not a product plugin: it has no persistence, timer or
real screen interactions beyond what the generic host needs to prove.
