//! Shared fixtures for the app probes.
//!
//! Warp Station's readiness gate resolves the companion `warp-agent-cli` beside
//! the registered `warp-agent` executable. The old probes named the test binary
//! as `warp-agent` and had no companion; these helpers install a tiny fake GUI
//! and companion in the scratch home instead, so the gate opens without a real
//! installation and nothing ever runs a real Warp Agent.

#![allow(dead_code)]

use std::path::{Path, PathBuf};

/// Write one fake executable script. On Unix it is chmod 0755; on Windows an
/// existing file is enough for the registry's executable check.
pub fn write_script(path: &Path, body: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("create fake executable parent");
    }
    std::fs::write(path, body).expect("write fake executable");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mut permissions = std::fs::metadata(path)
            .expect("fake executable metadata")
            .permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(path, permissions).expect("chmod fake executable");
    }
}

/// Write a scratch app registry naming `exe` as the suite's `warp-agent`.
pub fn write_registry(home: &Path, exe: &Path) {
    let registry = home.join(".warp").join("apps.json");
    if let Some(parent) = registry.parent() {
        std::fs::create_dir_all(parent).expect("create registry parent");
    }
    let mut apps = warpui_kit_platform::registry::AppsFile::default();
    apps.set("warp-agent", exe);
    warpui_kit_platform::registry::write_at(&registry, &apps).expect("write scratch registry");
}

/// Install a fake `warp-agent` GUI and its companion `warp-agent-cli` beside
/// it in `home`, and point the scratch registry at the GUI. Returns the GUI
/// path and the companion path.
pub fn install_fake_warp_agent(home: &Path) -> (PathBuf, PathBuf) {
    let bin = home.join("bin");
    let gui = bin.join(warpui_kit_platform::sibling::exe_name("warp-agent"));
    let cli = bin.join(warpui_kit_platform::sibling::exe_name("warp-agent-cli"));
    write_script(&gui, "#!/bin/sh\nexit 0\n");
    write_script(&cli, "#!/bin/sh\nexit 0\n");
    write_registry(home, &gui);
    (gui, cli)
}
