//! Launches the external warp-notes app (the Notes window of the warp
//! family): fire-and-forget, detached from Warp Station' lifetime, over the
//! shared ~/notes store. The binary comes from the suite's app registry; a
//! missing entry only fails that one launch.

use crate::process::{DetachedSpawn, hide_console};
use std::ffi::OsString;
use std::path::Path;
use warpui_kit_platform::sibling;

/// Which slice of the store the new window opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotesScope<'a> {
    /// The whole store, at its root: the titlebar's notes button and the
    /// surfaces that cross repositories (a global-search note hit, the
    /// summary's "Open in Notes"). The app must land here even when it
    /// remembered another scope, so the launch says so outright.
    WholeStore,
    /// One repository's notes folder, `<store root>/projects/<repo>`: the repo
    /// launchers.
    Repo(&'a str),
}

/// One warp-notes launch. The store root is always passed so a customized
/// `notes_store_path` setting follows; the scope is explicit so the titlebar
/// never inherits the selected repo, and the note to open is optional.
pub fn launch(store_root: &Path, scope: NotesScope<'_>, note: Option<&Path>) -> Result<(), String> {
    let Some(path) = sibling::launch_path("warp-notes") else {
        return Err(
            "warp-notes is not registered; run the suite installer or `warp-installer register`"
                .to_string(),
        );
    };
    let mut command = std::process::Command::new(&path);
    command.args(launch_args(store_root, scope, note));
    // the window outlives Warp Station: fully detached, no --parent watcher
    hide_console(&mut command);
    command
        .spawn_detached()
        .map_err(|err| format!("could not start warp-notes: {err}"))
}

/// The arguments after the executable: the store, the scope flag and the note.
fn launch_args(store_root: &Path, scope: NotesScope<'_>, note: Option<&Path>) -> Vec<OsString> {
    let mut args = vec![
        OsString::from("--store"),
        store_root.as_os_str().to_os_string(),
    ];
    match scope {
        // --root overrides the scope the app remembered from its last window
        NotesScope::WholeStore => args.push(OsString::from("--root")),
        NotesScope::Repo(repo) => {
            args.push(OsString::from("--repo"));
            args.push(OsString::from(repo));
        }
    }
    if let Some(note) = note {
        args.push(OsString::from("--note"));
        args.push(note.as_os_str().to_os_string());
    }
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(args: &[OsString]) -> Vec<String> {
        args.iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn a_missing_registry_entry_names_the_repair() {
        let _guard = crate::test_support::HOME_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let home = tempfile::tempdir().expect("scratch home");
        // A regular file as HOME makes both the registry read and the
        // bundle helper's `ensure` fail, so no built sibling can be found.
        let blocked = home.path().join("not-a-directory");
        std::fs::write(&blocked, b"").expect("blocked home");
        let original = std::env::var("HOME").ok();
        #[cfg(windows)]
        let original_userprofile = std::env::var("USERPROFILE").ok();
        // SAFETY: process-global env, held only for this test's body; the
        // lock keeps a sibling HOME reader from seeing this scratch root
        unsafe { std::env::set_var("HOME", &blocked) };
        #[cfg(windows)]
        unsafe {
            std::env::set_var("USERPROFILE", &blocked)
        };

        let err = launch(Path::new("/tmp/notes"), NotesScope::WholeStore, None).unwrap_err();

        match original {
            Some(home) => unsafe { std::env::set_var("HOME", home) },
            None => unsafe { std::env::remove_var("HOME") },
        }
        #[cfg(windows)]
        match original_userprofile {
            Some(home) => unsafe { std::env::set_var("USERPROFILE", home) },
            None => unsafe { std::env::remove_var("USERPROFILE") },
        }
        assert!(err.contains("not registered"), "{err}");
    }

    #[test]
    fn the_titlebar_launch_asks_for_the_whole_store() {
        let args = launch_args(Path::new("/tmp/notes"), NotesScope::WholeStore, None);
        assert_eq!(argv(&args), ["--store", "/tmp/notes", "--root"]);
    }

    #[test]
    fn a_note_hit_opens_the_whole_store_at_that_note() {
        let args = launch_args(
            Path::new("/tmp/notes"),
            NotesScope::WholeStore,
            Some(Path::new("/tmp/notes/beta/beta.md")),
        );
        assert_eq!(
            argv(&args),
            [
                "--store",
                "/tmp/notes",
                "--root",
                "--note",
                "/tmp/notes/beta/beta.md"
            ]
        );
    }

    #[test]
    fn a_repo_launch_pins_that_repo() {
        let args = launch_args(Path::new("/tmp/notes"), NotesScope::Repo("alpha"), None);
        assert_eq!(argv(&args), ["--store", "/tmp/notes", "--repo", "alpha"]);
    }
}
