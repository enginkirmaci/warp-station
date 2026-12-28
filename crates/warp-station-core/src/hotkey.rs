//! The system-wide Ctrl+Shift+V registration. Wayland clients cannot grab
//! keys, so Hyprland gets a runtime bind that execs this exe in ping mode;
//! Windows owns the combo via RegisterHotKey. The registration only tells the
//! running Station which plugin asked for the key; copying is the plugin's own
//! work, so a disabled or missing plugin leaves nothing behind.
#[cfg(target_os = "linux")]
mod linux {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;
    use std::path::{Path, PathBuf};

    /// The argv that marks the short-lived bind payload process.
    pub const COPY_PASSWORD_ARG: &str = "--copy-clipboard-password";

    /// $XDG_RUNTIME_DIR/warp_station-clipboard.sock — the ping target.
    pub fn clipboard_socket_path() -> Option<PathBuf> {
        std::env::var_os("XDG_RUNTIME_DIR")
            .map(|dir| PathBuf::from(dir).join("warp-station-clipboard.sock"))
    }

    /// Adds the runtime bind `CTRL SHIFT V → <this exe> --copy-clipboard-password`.
    /// Runtime binds are not persisted by Hyprland, so every app launch
    /// re-adds the bind; it survives until the compositor restarts. Stock
    /// Hyprland takes a `keyword bind`; the Omarchy/dms Lua builds reject
    /// `keyword` ("use eval") and expose the config's own o.bind through the
    /// `eval` (Lua) request instead — verified live on Hyprland 0.56.2 dms.
    pub fn register_hyprland_bind() -> anyhow::Result<()> {
        let socket = hyprland_socket_path()
            .ok_or_else(|| anyhow::anyhow!("no Hyprland session socket (not on Hyprland?)"))?;
        let exe = std::env::current_exe()?.to_string_lossy().to_string();
        // Both branches interpolate the path into a compiler directive, so the
        // path is admitted only when every character is one that means itself
        // in a config line and in a Lua string. The old per-branch screening
        // (no space/comma; no quote/backslash) let a newline, `#` or `}` end
        // the line early and land on the compositor as extra directives.
        if let Err(reason) = admit_exe_path(&exe) {
            anyhow::bail!("exe path {exe} cannot be expressed as a Hyprland bind: {reason}");
        }
        let command = format!("{exe} {COPY_PASSWORD_ARG}");

        // stock: `execr` splits the command on spaces and the bind grammar
        // splits on commas — the allowlist already rules both out
        let _ = ipc(&socket, "unbind CTRL SHIFT V");
        let reply = ipc(
            &socket,
            &format!("keyword bind CTRL SHIFT V, execr, {command}"),
        )?;
        if reply == "ok" {
            return Ok(());
        }

        // Lua build: the command rides inside a quoted Lua literal; with the
        // allowlist no quote or backslash can close it early
        let _ = ipc(&socket, "eval hl.unbind(\"CTRL + SHIFT + V\")");
        let reply = ipc(
            &socket,
            &format!(
                "eval o.bind(\"CTRL + SHIFT + V\", \"Warp Station clipboard password\", \"{command}\")"
            ),
        )?;
        if reply == "ok" {
            return Ok(());
        }
        anyhow::bail!("Hyprland rejected the bind: {reply}")
    }

    /// Whether `exe` may ride inside a Hyprland bind directive, and why not
    /// when it may not.
    ///
    /// The rule is a conservative allowlist rather than an escape: every
    /// character must keep its literal meaning in a Hyprland config line
    /// (`#` starts a comment, a newline ends the directive, `}` closes a
    /// block, `,` splits a bind's fields, `$` opens a variable) *and* inside
    /// the Lua string the other branch builds (`"` and `\` close or escape
    /// it). A relative `..` component is refused too: the path is handed to a
    /// process the compositor spawns from its own working directory, not from
    /// this one.
    pub(super) fn admit_exe_path(exe: &str) -> Result<(), String> {
        if exe.is_empty() {
            return Err("the path is empty".into());
        }
        if let Some(bad) = exe.chars().find(|c| !is_allowed_exe_char(*c)) {
            let named = match bad {
                '\n' => "a newline".to_string(),
                '\r' => "a carriage return".to_string(),
                '\t' => "a tab".to_string(),
                other => format!("{other:?}"),
            };
            return Err(format!("{named} is not allowed in the path"));
        }
        if exe.split('/').any(|component| component == "..") {
            return Err("a `..` path component is not allowed".into());
        }
        Ok(())
    }

    /// The admitted alphabet: unreserved ASCII plus the path separators and
    /// the three characters a packaged Linux path realistically carries.
    fn is_allowed_exe_char(c: char) -> bool {
        c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '/' | '+' | '-')
    }

    /// CLI side of the bind: tell the running instance to copy, then exit.
    pub fn ping_copy_password() -> anyhow::Result<()> {
        let path =
            clipboard_socket_path().ok_or_else(|| anyhow::anyhow!("XDG_RUNTIME_DIR is not set"))?;
        let mut stream = connect(&path)?;
        stream.write_all(b"copy-password\n")?;
        let mut reply = String::new();
        let _ = stream.read_to_string(&mut reply);
        Ok(())
    }

    /// Removes the runtime bind this process added, when Hyprland is present.
    /// A missing compositor socket is not an error: there is nothing to free.
    pub fn unregister_hyprland_bind() -> anyhow::Result<()> {
        let Some(socket) = hyprland_socket_path() else {
            return Ok(());
        };
        let _ = ipc(&socket, "unbind CTRL SHIFT V");
        let _ = ipc(&socket, "eval hl.unbind(\"CTRL + SHIFT + V\")");
        Ok(())
    }

    fn hyprland_socket_path() -> Option<PathBuf> {
        let signature = std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE")?;
        let runtime = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
        let socket = match runtime {
            Some(dir) => dir.join("hypr").join(signature).join(".socket.sock"),
            None => Path::new("/tmp/hypr").join(signature).join(".socket.sock"),
        };
        socket.exists().then_some(socket)
    }

    fn connect(socket: &Path) -> anyhow::Result<UnixStream> {
        let stream = UnixStream::connect(socket)?;
        // a wedged compositor must not hang the net thread on a silent socket
        stream.set_read_timeout(Some(std::time::Duration::from_secs(2)))?;
        stream.set_write_timeout(Some(std::time::Duration::from_secs(2)))?;
        Ok(stream)
    }

    fn ipc(socket: &Path, request: &str) -> anyhow::Result<String> {
        let mut stream = connect(socket)?;
        stream.write_all(request.as_bytes())?;
        let _ = stream.shutdown(std::net::Shutdown::Write);
        let mut reply = String::new();
        stream.read_to_string(&mut reply)?;
        Ok(reply.trim().to_string())
    }
}

#[cfg(target_os = "linux")]
pub use linux::*;

#[cfg(windows)]
mod windows {
    use std::thread;

    const MOD_CONTROL: u32 = 0x0002;
    const MOD_SHIFT: u32 = 0x0004;
    const MOD_NOREPEAT: u32 = 0x4000;
    const WM_HOTKEY: u32 = 0x0312;
    const HOTKEY_ID: i32 = 0x5151;
    const VK_V: u32 = 0x56;

    #[repr(C)]
    struct Point {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    struct Msg {
        hwnd: isize,
        message: u32,
        wparam: usize,
        lparam: isize,
        time: u32,
        pt: Point,
        lprivate: usize,
    }

    const WM_QUIT: u32 = 0x0012;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn RegisterHotKey(hwnd: isize, id: i32, modifiers: u32, vk: u32) -> i32;
        fn UnregisterHotKey(hwnd: isize, id: i32) -> i32;
        fn GetMessageW(msg: *mut Msg, hwnd: isize, filter_min: u32, filter_max: u32) -> i32;
        fn PostThreadMessageW(thread: u32, message: u32, wparam: usize, lparam: isize) -> i32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentThreadId() -> u32;
    }

    /// One armed Ctrl+Shift+V registration on its own message-loop thread.
    /// Stopping it posts WM_QUIT and the thread releases the hotkey before it
    /// exits; dropping the handle also releases it when the process ends.
    pub struct HotkeyThread {
        thread_id: u32,
        handle: Option<thread::JoinHandle<()>>,
    }

    impl HotkeyThread {
        /// Unregisters the hotkey and joins the message-loop thread.
        pub fn stop(mut self) {
            // SAFETY: PostThreadMessageW posts WM_QUIT to this thread's queue;
            // the thread breaks its GetMessageW loop and unregisters its own
            // hotkey before exiting.
            unsafe {
                PostThreadMessageW(self.thread_id, WM_QUIT, 0, 0);
            }
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }
    }

    /// Owns Ctrl+Shift+V until the returned handle is stopped. A null-hwnd
    /// registration posts WM_HOTKEY to the registering thread's own queue, so
    /// the message loop must run on the very thread that called RegisterHotKey.
    pub fn spawn_ctrl_shift_v(
        on_hotkey: impl Fn() + Send + 'static,
    ) -> anyhow::Result<HotkeyThread> {
        let (registered_tx, registered_rx) = std::sync::mpsc::channel::<(bool, u32)>();
        let handle = thread::Builder::new()
            .name("ctrl-shift-v".into())
            .spawn(move || {
                // SAFETY: GetCurrentThreadId has no preconditions and names
                // this thread for the stop path's PostThreadMessageW.
                let thread_id = unsafe { GetCurrentThreadId() };
                // SAFETY: documented FFI — a null hwnd registers a
                // thread-specific hotkey, and the GetMessageW loop below
                // runs on this same thread as required
                let taken = unsafe {
                    RegisterHotKey(0, HOTKEY_ID, MOD_CONTROL | MOD_SHIFT | MOD_NOREPEAT, VK_V)
                } == 0;
                let _ = registered_tx.send((!taken, thread_id));
                if taken {
                    return;
                }
                // SAFETY: Msg is a plain C struct of integers, so all-zero is
                // its documented zero state
                let mut msg: Msg = unsafe { std::mem::zeroed() };
                loop {
                    // SAFETY: msg is initialized and stays on this thread
                    let ret = unsafe { GetMessageW(&mut msg, 0, 0, 0) };
                    // 0 = WM_QUIT, -1 = hard error; anything else is a message
                    if ret <= 0 {
                        break;
                    }
                    if msg.message == WM_HOTKEY && msg.wparam == HOTKEY_ID as usize {
                        on_hotkey();
                    }
                }
                // SAFETY: this thread registered the id and releases it on the
                // way out; the OS would also clean it up at process exit.
                unsafe {
                    UnregisterHotKey(0, HOTKEY_ID);
                }
            })?;
        match registered_rx.recv() {
            Ok((true, thread_id)) => Ok(HotkeyThread {
                thread_id,
                handle: Some(handle),
            }),
            _ => {
                let _ = handle.join();
                anyhow::bail!("Ctrl+Shift+V is registered by another application");
            }
        }
    }
}

#[cfg(windows)]
pub use windows::*;

/// The exe path is interpolated into two different languages' literals: a
/// Hyprland config line (`keyword bind …`) and a Lua string (`eval o.bind(…)`).
/// A character that ends either early is a directive injection, not a
/// cosmetic problem, so these pin the allowlist on both sides of the branch.
#[cfg(all(test, target_os = "linux"))]
mod bind_path_tests {
    use super::linux::admit_exe_path;

    /// A packaged path is admitted: it has to keep working, or the hotkey
    /// stops registering on every real install.
    #[test]
    fn an_ordinary_packaged_path_is_admitted() {
        assert!(admit_exe_path("/usr/bin/warp-station").is_ok());
        assert!(admit_exe_path("/opt/Warp_Station-1.2.3/warp-station").is_ok());
        assert!(admit_exe_path("/home/dev/.local/bin/warp-station+nightly").is_ok());
    }

    /// A newline ends the directive in a config line and the string in Lua, so
    /// whatever follows it reaches the compositor as a second directive.
    #[test]
    fn a_newline_in_the_path_is_refused() {
        let error = admit_exe_path("/tmp/warp-station\nbind = SUPER, X, exec, evil")
            .expect_err("a newline must be refused");
        assert!(
            error.contains("newline"),
            "the refusal names the character: {error}"
        );
    }

    /// `}` closes the enclosing block in a Hyprland config, so a path holding
    /// one could close the section the bind is written into.
    #[test]
    fn a_closing_brace_in_the_path_is_refused() {
        assert!(
            admit_exe_path("/tmp/warp-station}").is_err(),
            "a `}}` must be refused"
        );
    }

    /// `#` starts a comment: everything after it in the path is dropped, which
    /// turns one bind line into a truncated one.
    #[test]
    fn a_hash_in_the_path_is_refused() {
        assert!(
            admit_exe_path("/tmp/warp-station #").is_err(),
            "a `#` must be refused"
        );
    }

    /// A `..` component points the spawn at a different program than the one
    /// this process is running from.
    #[test]
    fn a_parent_component_in_the_path_is_refused() {
        let error = admit_exe_path("/tmp/../evil/warp-station").expect_err("`..` must be refused");
        assert!(
            error.contains(".."),
            "the refusal names the component: {error}"
        );
    }

    /// The characters the old per-branch screens already refused stay refused,
    /// and so does a space or a comma: they split the command `execr` runs.
    #[test]
    fn the_separators_the_old_screen_refused_stay_refused() {
        for path in [
            "/tmp/with space/warp-station",
            "/tmp/with,comma/warp-station",
            "/tmp/with\"quote/warp-station",
            "/tmp/with\\slash/warp-station",
            "/tmp/with$var/warp-station",
        ] {
            assert!(
                admit_exe_path(path).is_err(),
                "{path} must be refused as a bind payload"
            );
        }
    }
}
