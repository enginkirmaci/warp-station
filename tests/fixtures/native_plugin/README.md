# Native plugin test fixture

A dependency-free `cdylib` used only by Station's native-plugin probes and
tests. It implements the ABI v1 C surface (`warp_plugin_abi_version`,
`warp_plugin_call`, `warp_plugin_free`) and returns a screen that exercises the
shared blocks plus `display`, `metrics`, `fields`, `switches` and `section`.

Build it for the host platform before running tests that need a real native
library:

```sh
PATH="$HOME/.cargo/bin:$PATH" cargo build --release \
  --manifest-path tests/fixtures/native_plugin/Cargo.toml
```

The artifact is `target/release/libwarp_native_fixture.so` on Linux and
`target/release/warp_native_fixture.dll` on Windows. Tests should copy it into a
scratch plugin package under the manifest's `library` path; never install it
into a real `~/.warp`.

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

The fixture is test code, not a product plugin: it has no persistence, timer or
real screen interactions beyond what the generic host needs to prove.
